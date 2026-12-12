package com.thermocontrol.mobile

import android.net.ConnectivityManager
import android.net.Network
import android.net.NetworkCapabilities
import java.io.IOException
import java.net.ConnectException
import java.net.HttpURLConnection
import java.net.Inet4Address
import java.net.Proxy
import java.net.SocketTimeoutException
import java.net.URL
import java.security.MessageDigest
import java.security.SecureRandom

internal class WifiOtaFailure(message: String) : Exception(message)

internal class WifiOtaClient(
    private val connectivity: ConnectivityManager,
    private val log: (String) -> Unit
) {
    // 中止请求由主线程发出、上传线程读取，用 @Volatile 发布当前连接。
    @Volatile private var activeConnection: HttpURLConnection? = null

    /** 关闭当前上传连接，让阻塞中的写循环立即以 IOException 退出。幂等，可在任意线程调用。 */
    fun abort() {
        runCatching { activeConnection?.disconnect() }
    }

    /**
     * 在已连接且与设备热点同网段的 Wi-Fi 上打开一条普通 HTTP GET，供运行记录接口复用。
     *
     * 记录接口没有 OTA 授权，无法像 [upload] 那样做 proof 归属校验，只能按网段选择网络，
     * 再由调用方核对响应状态码。调用方负责读取响应并断开连接；连接阶段最多 8 s，读取阶段用 [timeoutMs]。
     */
    fun openHotspotGet(ipv4: String, path: String, timeoutMs: Int): HttpURLConnection {
        require(timeoutMs > 0) { "timeoutMs must be positive" }
        val network = findOtaWifiNetworks(ipv4).first()
        return open(network, ipv4, path, timeoutMs).apply {
            // 热点通常已在手机旁边：连接阶段短超时，读阶段按调用方预算（列表 15 s / 单条 30 s）。
            connectTimeout = minOf(timeoutMs, 8_000)
            requestMethod = "GET"
            setRequestProperty("Accept", "application/json, application/octet-stream")
        }
    }

    fun upload(
        ipv4: String,
        token: String,
        hotspotPassword: String?,
        image: ByteArray,
        checkTarget: () -> Unit,
        shouldCancel: () -> Boolean,
        transferComplete: () -> Unit,
        progress: (Int) -> Unit
    ) {
        var stage = "查找设备热点网络"
        var verifiedNetwork: Network? = null
        try {
            val networks = findOtaWifiNetworks(ipv4)
            stage = "验证热点归属"
            checkTarget()
            val network = verifyHotspot(networks, ipv4, token)
            verifiedNetwork = network

            // 固件一次只接受一条 HTTP 连接，proof 响应后需要时间重新开始监听。
            Thread.sleep(HOTSPOT_CONNECTION_GAP_MS)
            stage = "建立上传连接"
            val connection = connectUpload(network, ipv4, token, image.size, checkTarget)
            activeConnection = connection
            try {
                stage = "传输固件"
                log("开始传输 ${image.size} 字节。")
                connection.outputStream.use { output ->
                    var sent = 0
                    while (sent < image.size) {
                        // 中止只对"还没发完字节"的传输生效：每片之前检查，尽快退出。
                        // 抛出后由下面的 finally 断开连接，固件侧据此中止并丢弃半写入槽。
                        if (shouldCancel()) throw WifiOtaFailure("固件传输已取消。")
                        val count = minOf(16 * 1024, image.size - sent)
                        output.write(image, sent, count)
                        sent += count
                        progress(sent)
                    }
                }
                stage = "等待写入和校验结果"
                // 字节已全部发出：设备开始校验并切换启动分区，从这里起不再接受中止。
                transferComplete()
                log("固件数据已发完，等待设备确认。")
                // 固件成功应答为 HTTP 200，响应体为空。设备随后可能立即掉线重启。
                val code = connection.responseCode
                if (code < 100) throw IOException("Invalid HTTP response")
                log("上传应答 HTTP $code。")
                if (code != HttpURLConnection.HTTP_OK) throw WifiOtaFailure(uploadError(code))
            } finally {
                activeConnection = null
                connection.disconnect()
            }
            log("设备已确认写入、校验并切换启动分区。")
        } catch (error: Exception) {
            if (error is InterruptedException) throw error
            log("${stage}失败（${error.javaClass.simpleName}）。")
            verifiedNetwork?.let { collectDeviceLog(it, ipv4, token, hotspotPassword) }
            throw when (error) {
                is WifiOtaFailure -> error
                is SecurityException -> WifiOtaFailure("${stage}受 Android 网络权限限制，请检查应用是否可以访问本地网络。")
                is SocketTimeoutException -> WifiOtaFailure(if (stage == "等待写入和校验结果") {
                    "等待设备确认超时。设备可能已写入并重启，请先重新连接并核对版本。"
                } else "${stage}超时，请检查设备热点连接后重试。")
                is IOException -> WifiOtaFailure(if (stage == "等待写入和校验结果") {
                    "设备确认前连接中断。请先重新连接并核对固件版本，再决定是否重试。"
                } else "${stage}时连接中断，请查看应用日志。")
                else -> WifiOtaFailure("${stage}失败，请查看应用日志。")
            }
        }
    }

    private fun findOtaWifiNetworks(ipv4: String): List<Network> {
        val target = ipv4.split('.').map { it.toInt().toByte() }.toByteArray()
        repeat(4) { attempt ->
            @Suppress("DEPRECATION") // 无互联网的热点可能不是系统默认网络。
            val wifi = connectivity.allNetworks.filter { network ->
                val capabilities = connectivity.getNetworkCapabilities(network) ?: return@filter false
                capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI) &&
                    !capabilities.hasTransport(NetworkCapabilities.TRANSPORT_VPN)
            }
            val matching = wifi.filter { network ->
                connectivity.getLinkProperties(network)?.linkAddresses?.any { link ->
                    val local = link.address as? Inet4Address ?: return@any false
                    matchesSubnet(local.address, link.prefixLength, target)
                } == true
            }
            if (matching.isNotEmpty() || attempt == 3) {
                log("发现 ${wifi.size} 个 Wi-Fi 网络，${matching.size} 个网段匹配设备热点。")
                if (matching.isNotEmpty()) return matching
                if (wifi.isEmpty()) throw WifiOtaFailure("Android 未发现已连接的 Wi-Fi。请连接设备热点并选择保持连接。")
                throw WifiOtaFailure("当前 Wi-Fi 未获得与设备热点同网段的 IPv4 地址。请重新加入设备热点。")
            }
            Thread.sleep(500)
        }
        error("未完成热点查找")
    }

    private fun verifyHotspot(networks: List<Network>, ipv4: String, token: String): Network {
        var unauthorized = false
        var receivedResponse = false
        for (network in networks) {
            val nonce = ByteArray(16).also { SecureRandom().nextBytes(it) }.toLowerHex()
            val expected = MessageDigest.getInstance("SHA-256")
                .digest("thermo-ap-ota-v1:$nonce:$token".encodeToByteArray())
                .toLowerHex().encodeToByteArray()
            try {
                val connection = open(network, ipv4, "/api/v1/ota/proof?nonce=$nonce", PROOF_TIMEOUT_MS)
                try {
                    val code = connection.responseCode
                    log("热点归属校验应答 HTTP $code。")
                    receivedResponse = true
                    if (code == 401 || code == 403) unauthorized = true
                    val proof = connection.getHeaderField("X-Thermo-Proof")
                    if (code == HttpURLConnection.HTTP_OK && proof != null &&
                        MessageDigest.isEqual(expected, proof.encodeToByteArray())) {
                        log("热点归属校验通过，上传固定使用该 Wi-Fi 网络。")
                        return network
                    }
                } finally {
                    connection.disconnect()
                }
            } catch (error: IOException) {
                log("热点归属校验连接失败（${error.javaClass.simpleName}）。")
            }
        }
        throw WifiOtaFailure(when {
            unauthorized -> "热点拒绝 OTA 授权，请确认连的是当前温控器热点再重新申请授权。"
            receivedResponse -> "无法验证热点属于当前温控器，请检查热点名称和设备固件版本。"
            else -> "无法访问设备热点的 OTA 服务。请确认手机已保持连接到该热点。"
        })
    }

    private fun connectUpload(
        network: Network, ipv4: String, token: String, size: Int, checkTarget: () -> Unit
    ): HttpURLConnection {
        repeat(2) { attempt ->
            checkTarget()
            val connection = open(network, ipv4, "/api/v1/ota", 60_000).apply {
                requestMethod = "POST"
                connectTimeout = 8_000
                doOutput = true
                setRequestProperty("Content-Type", "application/octet-stream")
                setRequestProperty("Authorization", "Bearer $token")
                setFixedLengthStreamingMode(size)
            }
            try {
                connection.connect()
                return connection
            } catch (error: Exception) {
                connection.disconnect()
                // 固件切换连接时可能拒绝 TCP 或丢弃建连包。开始发送正文后不重试。
                if (attempt > 0 || (error !is ConnectException && error !is SocketTimeoutException)) throw error
                log("上传 TCP 建连失败（${error.javaClass.simpleName}），等待固件重新监听后再试一次。")
                Thread.sleep(HOTSPOT_CONNECTION_GAP_MS)
            }
        }
        error("未完成上传连接")
    }

    private fun collectDeviceLog(network: Network, ipv4: String, token: String, password: String?) {
        try {
            // 只从通过归属校验的热点读取。日志接口不携带任何凭据。
            Thread.sleep(HOTSPOT_CONNECTION_GAP_MS)
            val connection = open(network, ipv4, "/log", 2_000)
            try {
                val code = connection.responseCode
                if (code != HttpURLConnection.HTTP_OK) {
                    log("读取设备 /log 应答 HTTP $code。")
                    return
                }
                val recent = connection.inputStream.use { input ->
                    val bytes = ByteArray(6144)
                    var size = 0
                    while (size < bytes.size) {
                        val count = input.read(bytes, size, bytes.size - size)
                        if (count < 0) break
                        size += count
                    }
                    String(bytes, 0, size, Charsets.UTF_8)
                }.lineSequence().map(String::trim).filter { line ->
                    line.isNotEmpty() && !line.contains(token) &&
                        (password.isNullOrEmpty() || !line.contains(password)) && !SENSITIVE_LOG.containsMatchIn(line)
                }.toList().takeLast(32)
                recent.forEach { log("[设备 /log] $it") }
            } finally {
                connection.disconnect()
            }
        } catch (error: Exception) {
            if (error is InterruptedException) Thread.currentThread().interrupt()
            log("读取设备 /log 失败（${error.javaClass.simpleName}）。")
        }
    }

    private fun open(network: Network, ipv4: String, path: String, timeout: Int): HttpURLConnection =
        (network.openConnection(URL("http://$ipv4$path"), Proxy.NO_PROXY) as HttpURLConnection).apply {
            connectTimeout = timeout
            readTimeout = timeout
            instanceFollowRedirects = false
            useCaches = false
            setRequestProperty("Connection", "close")
        }

    private fun matchesSubnet(local: ByteArray, prefix: Int, target: ByteArray): Boolean {
        if (prefix !in 1..32 || local.contentEquals(target)) return false
        val fullBytes = prefix / 8
        val remainder = prefix % 8
        for (index in 0 until fullBytes) if (local[index] != target[index]) return false
        if (remainder == 0) return true
        val mask = 0xff shl (8 - remainder)
        return (local[fullBytes].toInt() and mask) == (target[fullBytes].toInt() and mask)
    }

    private fun ByteArray.toLowerHex(): String = buildString(size * 2) {
        for (byte in this@toLowerHex) {
            val value = byte.toInt() and 0xff
            append(LOWER_HEX[value ushr 4])
            append(LOWER_HEX[value and 0x0f])
        }
    }

    private fun uploadError(code: Int): String = when (code) {
        400 -> "设备拒绝固件或校验失败（HTTP 400）。请选择对应设备的 OTA 应用镜像。"
        401, 403 -> "OTA_AUTH_REQUIRED"
        404, 405 -> "设备固件不支持此 OTA 上传接口（HTTP $code）。"
        409 -> "设备已有升级任务，请稍后重试（HTTP 409）。"
        413 -> "固件镜像超过 1,966,080 字节（HTTP 413）。"
        500 -> "设备写入或切换启动分区失败（HTTP 500）。请重新连接核对固件版本并查看日志。"
        else -> "设备返回意外的 OTA 应答（HTTP $code）。"
    }

    private companion object {
        const val HOTSPOT_CONNECTION_GAP_MS = 250L
        const val PROOF_TIMEOUT_MS = 5_000
        const val LOWER_HEX = "0123456789abcdef"
        val SENSITIVE_LOG = Regex("""\b(authorization|bearer|token|uploadtoken|password|passwd|psk)\b|密码|令牌""", RegexOption.IGNORE_CASE)
    }
}
