package com.thermocontrol.mobile

import android.content.Context
import android.net.ConnectivityManager
import android.net.LinkProperties
import android.net.Network
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.net.wifi.WifiConfiguration
import android.net.wifi.WifiManager
import android.net.wifi.WifiNetworkSpecifier
import android.os.Build
import android.os.Handler
import android.os.Looper
import org.json.JSONObject
import java.net.Inet4Address
import java.net.InetAddress

/**
 * 自动连接温控器的独立热点（ESP32 AP）。
 *
 * - Android 10（API 29）及以上：`WifiNetworkSpecifier` + `requestNetwork`，由系统弹窗确认连接；
 *   连接期间回调保持注册，直到 [disconnect]、热点丢失或页面离开。App 不绑定进程默认网络，
 *   只是让 Wi-Fi 网络出现在 `ConnectivityManager.allNetworks` 里，供 Wi-Fi OTA 的
 *   `Network.openConnection` 选择网段（见 WifiOtaClient）。
 * - Android 8/9：旧 `WifiManager.addNetwork` + `enableNetwork` 路径；成功后同样等待网段出现。
 *
 * 所有方法都在主线程调用（MainActivity.dispatch 已切到主线程），回调也回主线程。
 */
internal class HotspotWifi(
    context: Context,
    private val log: (String) -> Unit,
    private val onEvent: (JSONObject) -> Unit
) {
    private val connectivity = context.applicationContext.getSystemService(ConnectivityManager::class.java)
    private val wifiManager = context.applicationContext.getSystemService(WifiManager::class.java)
    private val mainHandler = Handler(Looper.getMainLooper())
    private var networkCallback: ConnectivityManager.NetworkCallback? = null
    private var pendingCompletion: ((String?) -> Unit)? = null
    private var pendingRequestId: Int = 0
    private var expectedIpv4: String? = null
    private var activeNetwork: Network? = null
    private var legacyNetworkId: Int = -1
    private val timeoutRunnable = Runnable { fail("连接设备热点超时，请重试或在系统 Wi-Fi 设置中手动连接。") }

    fun wifiApiVersion(): Int = 1

    /** 查询手机是否已在设备热点网段里（手动连接或本类连接都算）。 */
    fun state(ipv4: String): JSONObject = JSONObject()
        .put("connected", findHotspotNetwork(ipv4) != null)

    fun connect(ssid: String, password: String, ipv4: String, completion: (String?) -> Unit) {
        mainHandler.post {
            if (pendingCompletion != null) {
                completion("正在连接设备热点，请稍候。")
                return@post
            }
            if (ssid.isBlank() || password.length != 8 || password.any { !it.isDigit() }) {
                completion("设备热点凭据无效，请重新读取设备状态。")
                return@post
            }
            expectedIpv4 = ipv4.takeIf { isIpv4(it) }
            pendingCompletion = completion
            pendingRequestId += 1
            val requestId = pendingRequestId
            mainHandler.postDelayed(timeoutRunnable, CONNECT_TIMEOUT_MS)
            log("[热点] 开始自动连接设备热点。")
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) connectModern(ssid, password, requestId)
            else connectLegacy(ssid, password, requestId)
        }
    }

    fun disconnect() {
        mainHandler.post {
            pendingCompletion?.invoke("设备热点连接已取消。")
            cleanupRequest()
            expectedIpv4 = null
            legacyNetworkId = -1
        }
    }

    fun close() = disconnect()

    // ———— Android 10+：WifiNetworkSpecifier ————

    private fun connectModern(ssid: String, password: String, requestId: Int) {
        val specifier = try {
            WifiNetworkSpecifier.Builder()
                .setSsid(ssid)
                .setWpa2Passphrase(password)
                .build()
        } catch (error: Exception) {
            fail("设备热点连接参数无效：${error.javaClass.simpleName}")
            return
        }
        val request = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            .setNetworkSpecifier(specifier)
            .build()
        val callback = object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                if (requestId != pendingRequestId || pendingCompletion == null) return
                activeNetwork = network
                checkModernLink(network, requestId)
            }

            override fun onLinkPropertiesChanged(network: Network, linkProperties: LinkProperties) {
                if (requestId != pendingRequestId || pendingCompletion == null) return
                checkModernLink(network, requestId)
            }

            override fun onLost(network: Network) {
                if (network != activeNetwork) return
                activeNetwork = null
                if (pendingCompletion != null) {
                    fail("设备热点连接已断开。")
                    return
                }
                cleanupRequest()
                onEvent(JSONObject().put("state", "lost")
                    .put("message", "设备热点连接已断开，可在「设备热点」中重新连接。"))
            }

            override fun onUnavailable() {
                if (requestId != pendingRequestId) return
                fail("系统未允许连接设备热点，请重试或在系统 Wi-Fi 设置中手动连接。")
            }
        }
        networkCallback = callback
        try {
            connectivity.requestNetwork(request, callback, CONNECT_TIMEOUT_MS.toInt())
        } catch (error: Exception) {
            fail("无法请求连接设备热点：${error.javaClass.simpleName}")
        }
    }

    private fun checkModernLink(network: Network, requestId: Int) {
        if (requestId != pendingRequestId || pendingCompletion == null) return
        val properties = try { connectivity.getLinkProperties(network) } catch (_: Exception) { null } ?: return
        if (!properties.hasMatchingIpv4()) return
        activeNetwork = network
        succeed()
    }

    // ———— Android 8/9：旧 WifiManager 路径 ————

    @Suppress("DEPRECATION")
    private fun connectLegacy(ssid: String, password: String, requestId: Int) {
        val manager = wifiManager
        if (manager == null || !manager.isWifiEnabled) {
            fail("请先打开手机的 Wi-Fi 开关后重试。")
            return
        }
        try {
            val configuration = WifiConfiguration().apply {
                SSID = "\"$ssid\""
                preSharedKey = "\"$password\""
                allowedKeyManagement.set(WifiConfiguration.KeyMgmt.WPA_PSK)
                allowedProtocols.set(WifiConfiguration.Protocol.RSN)
            }
            val existing = manager.configuredNetworks
                ?.firstOrNull { it.SSID == configuration.SSID }?.networkId
            val networkId = existing ?: manager.addNetwork(configuration)
            if (networkId == -1) {
                fail("系统拒绝添加设备热点网络，请检查 Wi-Fi 权限后重试。")
                return
            }
            legacyNetworkId = networkId
            if (!manager.enableNetwork(networkId, true)) {
                fail("系统未能启用设备热点网络，请在系统 Wi-Fi 设置中手动连接。")
                return
            }
            manager.reconnect()
            pollLegacy(requestId, System.currentTimeMillis() + CONNECT_TIMEOUT_MS)
        } catch (error: SecurityException) {
            fail("缺少 Wi-Fi 权限，无法自动连接设备热点。")
        } catch (error: Exception) {
            fail("无法自动连接设备热点：${error.javaClass.simpleName}")
        }
    }

    private fun pollLegacy(requestId: Int, deadline: Long) {
        mainHandler.postDelayed({
            if (requestId != pendingRequestId || pendingCompletion == null) return@postDelayed
            if (findHotspotNetwork(expectedIpv4 ?: "") != null) succeed()
            else if (System.currentTimeMillis() >= deadline) {
                fail("连接设备热点超时，请重试或在系统 Wi-Fi 设置中手动连接。")
            } else pollLegacy(requestId, deadline)
        }, 500)
    }

    // ———— 公共 ————

    private fun succeed() {
        val completion = pendingCompletion ?: return
        pendingCompletion = null
        mainHandler.removeCallbacks(timeoutRunnable)
        log("[热点] 已连接设备热点。")
        completion(null)
        onEvent(JSONObject().put("state", "connected"))
    }

    private fun fail(message: String) {
        val completion = pendingCompletion ?: return
        pendingCompletion = null
        mainHandler.removeCallbacks(timeoutRunnable)
        cleanupRequest()
        log("[热点] 自动连接失败：$message")
        completion(message)
        onEvent(JSONObject().put("state", "failed").put("message", message))
    }

    private fun cleanupRequest() {
        mainHandler.removeCallbacks(timeoutRunnable)
        val callback = networkCallback
        networkCallback = null
        if (callback != null) {
            try { connectivity.unregisterNetworkCallback(callback) } catch (_: Exception) { }
        }
        activeNetwork = null
    }

    /** 找到 Wi-Fi 网络里与设备热点同 /24 网段的 IPv4。expectedIpv4 为空时接受任一 Wi-Fi IPv4。 */
    private fun findHotspotNetwork(ipv4: String): Network? {
        val expected = ipv4.takeIf { isIpv4(it) }?.let { parseIpv4(it) }
        return try {
            connectivity.allNetworks.firstOrNull { network ->
                val capabilities = connectivity.getNetworkCapabilities(network) ?: return@firstOrNull false
                if (!capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) return@firstOrNull false
                val properties = connectivity.getLinkProperties(network) ?: return@firstOrNull false
                properties.linkAddresses.any { link ->
                    val address = link.address
                    if (address !is Inet4Address || address.isLoopbackAddress) return@any false
                    expected == null || sameClass24(address, expected)
                }
            }
        } catch (_: Exception) {
            null
        }
    }

    private fun LinkProperties.hasMatchingIpv4(): Boolean {
        val expected = expectedIpv4?.takeIf { isIpv4(it) }?.let { parseIpv4(it) }
        return linkAddresses.any { link ->
            val address = link.address
            address is Inet4Address && !address.isLoopbackAddress && (expected == null || sameClass24(address, expected))
        }
    }

    private fun sameClass24(left: InetAddress, right: InetAddress): Boolean {
        val a = left.address
        val b = right.address
        return a.size == 4 && b.size == 4 &&
            a[0] == b[0] && a[1] == b[1] && a[2] == b[2]
    }

    private fun isIpv4(value: String): Boolean {
        val parts = value.split('.')
        return parts.size == 4 && parts.all { part ->
            part.isNotEmpty() && part.length <= 3 && part.all { it.isDigit() } && part.toInt() in 0..255
        }
    }

    private fun parseIpv4(value: String): InetAddress? = try {
        InetAddress.getByName(value)
    } catch (_: Exception) {
        null
    }

    private companion object {
        const val CONNECT_TIMEOUT_MS = 30_000L
    }
}
