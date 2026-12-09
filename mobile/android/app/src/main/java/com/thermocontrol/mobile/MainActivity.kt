package com.thermocontrol.mobile

import android.Manifest
import android.app.Activity
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothDevice
import android.bluetooth.BluetoothGatt
import android.bluetooth.BluetoothGattCallback
import android.bluetooth.BluetoothGattCharacteristic
import android.bluetooth.BluetoothManager
import android.bluetooth.BluetoothProfile
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.net.ConnectivityManager
import android.net.NetworkCapabilities
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import android.webkit.JavascriptInterface
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.ValueCallback
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import org.json.JSONArray
import org.json.JSONObject
import java.io.ByteArrayOutputStream
import java.net.HttpURLConnection
import java.net.Inet4Address
import java.net.URL
import java.nio.charset.StandardCharsets
import java.util.UUID
import java.util.concurrent.Executors
import kotlin.math.roundToInt

class MainActivity : Activity() {
    private lateinit var webView: WebView
    private lateinit var ble: BleClient
    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newSingleThreadExecutor()
    private var permissionContinuation: (() -> Unit)? = null
    private var fileChooserCallback: ValueCallback<Array<Uri>>? = null

    private val bondReceiver = object : BroadcastReceiver() {
        override fun onReceive(context: Context?, intent: Intent?) {
            if (intent?.action != BluetoothDevice.ACTION_BOND_STATE_CHANGED) return
            @Suppress("DEPRECATION")
            val device = intent.getParcelableExtra(BluetoothDevice.EXTRA_DEVICE) as? BluetoothDevice ?: return
            val state = intent.getIntExtra(BluetoothDevice.EXTRA_BOND_STATE, BluetoothDevice.ERROR)
            ble.onBondStateChanged(device, state)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        window.statusBarColor = android.graphics.Color.rgb(11, 16, 20)
        window.navigationBarColor = android.graphics.Color.rgb(11, 16, 20)
        ble = BleClient()
        val bondFilter = IntentFilter(BluetoothDevice.ACTION_BOND_STATE_CHANGED)
        if (Build.VERSION.SDK_INT >= 33) registerReceiver(bondReceiver, bondFilter, Context.RECEIVER_NOT_EXPORTED)
        else registerReceiver(bondReceiver, bondFilter)

        webView = WebView(this)
        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = false
            allowFileAccess = true
            allowContentAccess = false
            allowFileAccessFromFileURLs = false
            allowUniversalAccessFromFileURLs = false
            javaScriptCanOpenWindowsAutomatically = false
            setSupportMultipleWindows(false)
            mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_NEVER_ALLOW
        }
        webView.addJavascriptInterface(NativeBridge(), "AndroidBridge")
        webView.webChromeClient = object : WebChromeClient() {
            override fun onShowFileChooser(
                webView: WebView?,
                filePathCallback: ValueCallback<Array<Uri>>?,
                fileChooserParams: FileChooserParams?
            ): Boolean {
                fileChooserCallback?.onReceiveValue(null)
                fileChooserCallback = filePathCallback
                return try {
                    val params = fileChooserParams ?: run { fileChooserCallback = null; return false }
                    val intent = params.createIntent()
                    startActivityForResult(intent, REQUEST_FILE_PICKER)
                    true
                } catch (_: Exception) {
                    fileChooserCallback?.onReceiveValue(null)
                    fileChooserCallback = null
                    false
                }
            }
        }
        webView.webViewClient = object : WebViewClient() {
            override fun shouldOverrideUrlLoading(view: WebView?, request: WebResourceRequest?): Boolean {
                val uri = request?.url ?: return true
                return !(uri.scheme == "file" && uri.path?.startsWith("/android_asset/") == true)
            }
        }
        setContentView(FrameLayout(this).apply {
            addView(webView, FrameLayout.LayoutParams(-1, -1))
        })
        webView.loadUrl("file:///android_asset/index.html")
    }

    override fun onDestroy() {
        try { unregisterReceiver(bondReceiver) } catch (_: IllegalArgumentException) { }
        ble.close()
        ioExecutor.shutdownNow()
        fileChooserCallback?.onReceiveValue(null); fileChooserCallback = null
        webView.removeJavascriptInterface("AndroidBridge")
        webView.destroy()
        super.onDestroy()
    }

    private fun ensureBluetoothPermissions(forScan: Boolean, continuation: () -> Unit) {
        val needed = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            if (checkSelfPermission(Manifest.permission.BLUETOOTH_SCAN) != PackageManager.PERMISSION_GRANTED) needed += Manifest.permission.BLUETOOTH_SCAN
            if (checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) != PackageManager.PERMISSION_GRANTED) needed += Manifest.permission.BLUETOOTH_CONNECT
        } else if (forScan && checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) != PackageManager.PERMISSION_GRANTED) {
            needed += Manifest.permission.ACCESS_FINE_LOCATION
        }
        if (needed.isEmpty()) continuation()
        else {
            permissionContinuation = continuation
            requestPermissions(needed.toTypedArray(), REQUEST_BLUETOOTH)
        }
    }

    @Deprecated("Required for the minSdk legacy Bluetooth permission flow")
    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode != REQUEST_BLUETOOTH) return
        val continuation = permissionContinuation
        permissionContinuation = null
        if (grantResults.isNotEmpty() && grantResults.all { it == PackageManager.PERMISSION_GRANTED }) continuation?.invoke()
        else emitEvent("error", JSONObject().put("message", "蓝牙权限未授予，无法扫描或连接设备。"))
    }

    @Deprecated("Required by WebChromeClient file chooser on supported Android versions")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == REQUEST_FILE_PICKER) {
            val callback = fileChooserCallback
            fileChooserCallback = null
            callback?.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(resultCode, data))
            return
        }
        super.onActivityResult(requestCode, resultCode, data)
    }
    private inner class NativeBridge {
        @JavascriptInterface
        fun invoke(action: String, payloadJson: String, requestId: String) {
            // WebView JS 接口运行在线程池中；UI 与 GATT 状态统一回到主线程。
            mainHandler.post {
                val payload = try { JSONObject(payloadJson) } catch (_: Exception) { JSONObject() }
                dispatch(action, payload, requestId)
            }
        }
    }

    private fun dispatch(action: String, payload: JSONObject, requestId: String) {
        when (action) {
            "scan" -> ensureBluetoothPermissions(true) {
                val error = ble.startScan()
                if (error == null) result(requestId, true, JSONObject()) else result(requestId, false, error)
            }
            "stopScan" -> { ble.stopScan(); result(requestId, true, JSONObject()) }
            "connect" -> ensureBluetoothPermissions(false) {
                val address = payload.optString("id")
                ble.connect(address) { error ->
                    if (error == null) result(requestId, true, JSONObject()) else result(requestId, false, error)
                }
            }
            "disconnect" -> { ble.disconnect(); result(requestId, true, JSONObject()) }
            "readConfig" -> ble.readJson(UUID_CONFIG) { config, error ->
                if (error != null) result(requestId, false, error) else result(requestId, true, config!!)
            }
            "readStatus" -> ble.readJson(UUID_STATUS) { status, error ->
                if (error != null) result(requestId, false, error)
                else { ble.publishStatus(status!!); result(requestId, true, JSONObject()) }
            }
            "saveConfig" -> {
                val config = payload.optJSONObject("config")
                if (config == null || config.optInt("schemaVersion") != 1) result(requestId, false, "配置版本无效。")
                else {
                    val nameError = deviceNameError(config.optString("deviceName"))
                    if (nameError != null) result(requestId, false, nameError)
                    else ble.writeJson(UUID_CONFIG, config) { error ->
                        if (error == null) result(requestId, true, JSONObject()) else result(requestId, false, error)
                    }
                }
            }
            "sendWifi" -> {
                val credentials = JSONObject().put("ssid", payload.optString("ssid")).put("password", payload.optString("password"))
                ble.writeJson(UUID_WIFI, credentials) { error ->
                    if (error == null) result(requestId, true, JSONObject()) else result(requestId, false, "Wi-Fi \u51ed\u636e\u53d1\u9001\u5931\u8d25\uff0c\u8bf7\u786e\u8ba4\u8bbe\u5907\u914d\u5bf9\u5df2\u52a0\u5bc6\u3002")
                }
            }
            "rename" -> {
                val name = payload.optString("name").trim()
                val nameError = deviceNameError(name)
                if (nameError != null) result(requestId, false, nameError)
                else {
                    val command = JSONObject().put("schemaVersion", 1).put("op", "rename").put("name", name)
                    ble.writeJson(UUID_CONTROL, command) { error ->
                        if (error == null) result(requestId, true, JSONObject()) else result(requestId, false, error)
                    }
                }
            }
            "authorizeOTA" -> {
                val command = JSONObject().put("schemaVersion", 1).put("op", "ota.authorize")
                ble.writeJson(UUID_CONTROL, command) { error ->
                    if (error == null) result(requestId, true, JSONObject()) else result(requestId, false, "OTA 授权命令发送失败。")
                }
            }
            "uploadFirmware" -> uploadFirmware(payload, requestId)
            else -> result(requestId, false, "不支持的原生操作。")
        }
    }

    private fun uploadFirmware(payload: JSONObject, requestId: String) {
        val ipv4 = payload.optString("ipv4")
        val token = payload.optString("token")
        val fileName = payload.optString("fileName")
        val encoded = payload.optString("base64")
        if (!ble.isConnected || !ble.wifiConnected || ipv4 != ble.deviceIPv4 || token.isBlank()) {
            result(requestId, false, "设备连接或 OTA 授权已失效，请重新授权。")
            return
        }
        val tokenSafe = token.isNotEmpty() && token.all { it in 'A'..'Z' || it in 'a'..'z' || it in '0'..'9' || it in "-._~+/=" }
        if (!validIPv4(ipv4) || !fileName.lowercase().endsWith(".bin") || token.length > 2048 || !tokenSafe || encoded.length > 2621440) {
            result(requestId, false, "设备地址或 OTA 授权无效，请重新授权。")
            return
        }
        ioExecutor.execute {
            try {
                val bytes = android.util.Base64.decode(encoded, android.util.Base64.DEFAULT)
                if (bytes.isEmpty() || bytes.size > 1_966_080) throw UploadFailure("固件大小需大于 0 且不超过 1,966,080 bytes。")
                if (!isOnSameWifiSubnet(ipv4)) throw UploadFailure("手机与设备不在同一 Wi-Fi 网段，请连接到设备所在网络。")
                if (!ble.isConnected || !ble.wifiConnected || ble.deviceIPv4 != ipv4) throw UploadFailure("设备连接状态或地址已变化，请重新授权。")
                val connection = (URL("http://$ipv4/api/v1/ota").openConnection() as HttpURLConnection).apply {
                    requestMethod = "POST"
                    connectTimeout = 8000
                    readTimeout = 60000
                    doOutput = true
                    instanceFollowRedirects = false
                    setRequestProperty("Content-Type", "application/octet-stream")
                    setRequestProperty("Authorization", "Bearer $token")
                    setFixedLengthStreamingMode(bytes.size)
                }
                connection.outputStream.use { output ->
                    var offset = 0
                    while (offset < bytes.size) {
                        val count = minOf(16 * 1024, bytes.size - offset)
                        output.write(bytes, offset, count)
                        offset += count
                        emitEvent("otaProgress", JSONObject().put("state", "uploading").put("progressPercent", offset * 100.0 / bytes.size))
                    }
                }
                val code = connection.responseCode
                val body = (if (code in 200..299) connection.inputStream else connection.errorStream)
                    ?.use { stream ->
                        val out = ByteArrayOutputStream()
                        val buffer = ByteArray(1024)
                        while (out.size() < 8192) {
                            val count = stream.read(buffer, 0, minOf(buffer.size, 8192 - out.size()))
                            if (count < 0) break
                            out.write(buffer, 0, count)
                        }
                        out.toByteArray()
                    } ?: ByteArray(0)
                connection.disconnect()
                if (code == 401 || code == 403) throw UploadFailure("OTA_AUTH_REQUIRED")
                if (code !in 200..299) throw UploadFailure(otaErrorMessage(code))
                val response = try { JSONObject(String(body, StandardCharsets.UTF_8)) } catch (_: Exception) { JSONObject() }
                mainHandler.post {
                    emitEvent("otaProgress", JSONObject().put("state", response.optString("state", "uploaded")).put("progressPercent", response.optDouble("progressPercent", 100.0)))
                    result(requestId, true, JSONObject().put("message", "固件已上传，设备正在校验并切换版本。"))
                }
            } catch (failure: UploadFailure) {
                mainHandler.post { result(requestId, false, failure.message ?: "OTA 上传失败。") }
            } catch (_: Exception) {
                mainHandler.post { result(requestId, false, "局域网 OTA 上传失败，请检查 Wi-Fi、设备地址与授权状态。") }
            }
        }
    }

    private fun isOnSameWifiSubnet(ip: String): Boolean {
        val target = try { (URL("http://$ip").host.let { java.net.InetAddress.getByName(it) } as? Inet4Address)?.address } catch (_: Exception) { null } ?: return false
        val manager = getSystemService(Context.CONNECTIVITY_SERVICE) as ConnectivityManager
        val network = manager.activeNetwork ?: return false
        val capabilities = manager.getNetworkCapabilities(network) ?: return false
        if (!capabilities.hasTransport(NetworkCapabilities.TRANSPORT_WIFI)) return false
        val properties = manager.getLinkProperties(network) ?: return false
        return properties.linkAddresses.any { link ->
            val local = link.address as? Inet4Address ?: return@any false
            val prefix = link.prefixLength
            if (prefix !in 1..32) return@any false
            val localBytes = local.address
            if (localBytes.size != target.size) return@any false
            val fullBytes = prefix / 8
            val remainder = prefix % 8
            for (index in 0 until fullBytes) if (localBytes[index] != target[index]) return@any false
            if (remainder > 0) {
                val mask = (0xff shl (8 - remainder)) and 0xff
                if ((localBytes[fullBytes].toInt() and 0xff and mask) != (target[fullBytes].toInt() and 0xff and mask)) return@any false
            }
            true
        }
    }

    private fun validIPv4(value: String): Boolean {
        val parts = value.split('.')
        return parts.size == 4 && parts.all { it.toIntOrNull()?.let { n -> n in 0..255 && it == n.toString() } == true }
    }

    /** 名称规则见 protocol/README.md：1..24 个 Unicode 字符，UTF-8 编码后不超过 96 字节，禁止控制字符。 */
    private fun deviceNameError(name: String): String? = when {
        name.isEmpty() -> "设备名称不能为空。"
        name.codePointCount(0, name.length) > 24 -> "设备名称最多 24 个 Unicode 字符。"
        name.toByteArray(StandardCharsets.UTF_8).size > 96 -> "设备名称编码后不能超过 96 个 UTF-8 字节。"
        name.any { it.code < 0x20 || it.code in 0x7F..0x9F } -> "设备名称不能包含控制字符。"
        else -> null
    }

    /** OTA 状态码提示见 protocol/README.md 的状态码表；401/403 由调用方转成重新授权。 */
    private fun otaErrorMessage(code: Int): String = when (code) {
        400 -> "设备拒绝固件：镜像为空、非 ESP-IDF app 镜像或校验失败（HTTP 400）。"
        404 -> "设备未提供 OTA 接口 /api/v1/ota（HTTP 404），请确认设备固件版本。"
        405 -> "设备拒绝 POST 方法（HTTP 405）。"
        409 -> "设备正在接收固件，请稍后重试（HTTP 409）。"
        413 -> "固件镜像超过 1,966,080 字节，设备拒绝接收（HTTP 413）。"
        500 -> "设备写入或切换启动分区失败，启动分区未改变（HTTP 500）。"
        else -> "设备拒绝固件上传（HTTP $code）。"
    }

    private class UploadFailure(message: String) : Exception(message)

    private fun result(id: String, ok: Boolean, value: Any?) {
        val valueJson = when (value) {
            null -> "null"
            is JSONObject, is JSONArray -> value.toString()
            else -> JSONObject.quote(value.toString())
        }
        val script = "window.thermoNativeResult(${JSONObject.quote(id)},$ok,$valueJson)"
        mainHandler.post { if (::webView.isInitialized) webView.evaluateJavascript(script, null) }
    }

    private fun emitEvent(name: String, payload: JSONObject) {
        val script = "window.thermoNativeEvent(${JSONObject.quote(name)},${payload})"
        mainHandler.post { if (::webView.isInitialized) webView.evaluateJavascript(script, null) }
    }

    private class GattOperation(
        val uuid: UUID,
        val isRead: Boolean,
        val complete: (ByteArray?, String?) -> Unit,
        onTimeout: (GattOperation) -> Unit
    ) {
        val timeout = Runnable { onTimeout(this) }
    }

    private inner class BleClient {
        private val manager = getSystemService(Context.BLUETOOTH_SERVICE) as BluetoothManager
        private val adapter: BluetoothAdapter? get() = manager.adapter
        private var scannerCallback: ScanCallback? = null
        private var pendingBondDevice: BluetoothDevice? = null
        private var pendingConnect: ((String?) -> Unit)? = null
        @Volatile private var gatt: BluetoothGatt? = null
        private var chars: Map<UUID, BluetoothGattCharacteristic> = emptyMap()
        private var connectCallback: ((String?) -> Unit)? = null
        private var activeOperation: GattOperation? = null
        private val transactionQueue = java.util.ArrayDeque<() -> Unit>()
        private var transactionActive = false
        @Volatile private var latestStatus: JSONObject? = null

        val isConnected: Boolean get() = gatt?.let { it.getService(UUID_SERVICE) != null } == true
        val wifiConnected: Boolean get() = latestStatus?.optJSONObject("wifi")?.optBoolean("connected") == true
        val deviceIPv4: String? get() = latestStatus?.optJSONObject("wifi")?.optString("ipv4")?.takeIf { it != "null" && validIPv4(it) }

        fun startScan(): String? {
            val btAdapter = adapter ?: return "此设备没有蓝牙适配器。"
            if (!btAdapter.isEnabled) return "请先打开系统蓝牙。"
            return try {
                stopScan()
                emitEvent("scanState", JSONObject().put("scanning", true))
                val callback = object : ScanCallback() {
                    override fun onScanResult(callbackType: Int, result: ScanResult) {
                        val name = result.scanRecord?.deviceName ?: try { result.device.name } catch (_: SecurityException) { null }
                        emitEvent("deviceFound", JSONObject().put("id", result.device.address).put("name", name ?: "").put("rssi", result.rssi))
                    }
                    override fun onScanFailed(errorCode: Int) {
                        emitEvent("scanState", JSONObject().put("scanning", false).put("error", "蓝牙扫描失败，请检查系统蓝牙状态。"))
                    }
                }
                scannerCallback = callback
                val filters = listOf(ScanFilter.Builder().setServiceUuid(ParcelUuid(UUID_SERVICE)).build())
                val settings = ScanSettings.Builder().setScanMode(ScanSettings.SCAN_MODE_LOW_LATENCY).build()
                btAdapter.bluetoothLeScanner?.startScan(filters, settings, callback) ?: return "蓝牙扫描器不可用。"
                null
            } catch (_: SecurityException) { "蓝牙扫描权限未授予。" }
            catch (_: Exception) { "无法启动蓝牙扫描。" }
        }

        fun stopScan() {
            try { scannerCallback?.let { adapter?.bluetoothLeScanner?.stopScan(it) } } catch (_: Exception) { }
            scannerCallback = null
            emitEvent("scanState", JSONObject().put("scanning", false))
        }

        fun connect(address: String, completion: (String?) -> Unit) {
            if (pendingConnect != null || connectCallback != null) { completion("正在连接其他设备，请稍候。"); return }
            val btAdapter = adapter ?: run { completion("此设备没有蓝牙适配器。"); return }
            val device = try { btAdapter.getRemoteDevice(address) } catch (_: Exception) { completion("设备地址无效。"); return }
            stopScan()
            pendingConnect = completion
            try {
                when (device.bondState) {
                    BluetoothDevice.BOND_BONDED -> openGatt(device)
                    BluetoothDevice.BOND_BONDING -> pendingBondDevice = device
                    else -> {
                        pendingBondDevice = device
                        if (!device.createBond()) failConnect("无法启动系统蓝牙配对，请重试。")
                    }
                }
            } catch (_: SecurityException) { failConnect("蓝牙连接权限未授予。") }
        }

        fun onBondStateChanged(device: BluetoothDevice, bondState: Int) {
            if (pendingBondDevice?.address != device.address) return
            when (bondState) {
                BluetoothDevice.BOND_BONDED -> { pendingBondDevice = null; openGatt(device) }
                BluetoothDevice.BOND_NONE -> failConnect("蓝牙配对未完成，GATT 操作已取消。")
            }
        }

        private fun openGatt(device: BluetoothDevice) {
            pendingBondDevice = null
            if (device.bondState != BluetoothDevice.BOND_BONDED) { failConnect("设备尚未完成配对，已阻止 GATT 操作。"); return }
            closeGatt("蓝牙连接已切换。")
            connectCallback = pendingConnect
            pendingConnect = null
            try {
                gatt = device.connectGatt(this@MainActivity, false, gattCallback, BluetoothDevice.TRANSPORT_LE)
                if (gatt == null) failConnect("无法建立蓝牙连接。")
            } catch (_: SecurityException) { failConnect("蓝牙连接权限未授予。") }
        }

        private fun failConnect(message: String) {
            pendingBondDevice = null
            val bondCallback = pendingConnect
            pendingConnect = null
            closeGatt(message)
            bondCallback?.invoke(message)
        }

        private fun onCurrentGatt(callbackGatt: BluetoothGatt, action: () -> Unit) {
            // 所有 GATT 回调、超时和事务状态都在主线程处理。
            mainHandler.post { if (gatt === callbackGatt) action() }
        }

        private val gattCallback = object : BluetoothGattCallback() {
            override fun onConnectionStateChange(callbackGatt: BluetoothGatt, status: Int, newState: Int) {
                onCurrentGatt(callbackGatt) {
                    if (status != BluetoothGatt.GATT_SUCCESS || newState == BluetoothProfile.STATE_DISCONNECTED) {
                        closeGatt("蓝牙连接中断，请重新连接。", requestDisconnect = false)
                        emitEvent("disconnected", JSONObject())
                    } else if (newState == BluetoothProfile.STATE_CONNECTED) {
                        val error = try {
                            when {
                                !isBonded(callbackGatt) -> "GATT 未配对，已阻止后续操作。"
                                !callbackGatt.requestMtu(517) && !callbackGatt.discoverServices() -> "无法启动 GATT 服务发现。"
                                else -> null
                            }
                        } catch (_: SecurityException) { "蓝牙连接权限未授予。" }
                        if (error != null) failConnect(error)
                    }
                }
            }

            override fun onMtuChanged(callbackGatt: BluetoothGatt, mtu: Int, status: Int) {
                onCurrentGatt(callbackGatt) {
                    val started = try { callbackGatt.discoverServices() } catch (_: SecurityException) { false }
                    if (!started) failConnect("无法启动 GATT 服务发现。")
                }
            }

            override fun onServicesDiscovered(callbackGatt: BluetoothGatt, status: Int) {
                onCurrentGatt(callbackGatt) { completeServiceDiscovery(callbackGatt, status) }
            }

            @Deprecated("Legacy callback retained for API 26-32")
            override fun onCharacteristicRead(callbackGatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, status: Int) {
                if (Build.VERSION.SDK_INT < 33) {
                    handleRead(callbackGatt, characteristic.uuid, characteristic.value?.copyOf(), status)
                }
            }

            override fun onCharacteristicRead(callbackGatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, value: ByteArray, status: Int) {
                handleRead(callbackGatt, characteristic.uuid, value, status)
            }

            override fun onCharacteristicWrite(callbackGatt: BluetoothGatt, characteristic: BluetoothGattCharacteristic, status: Int) {
                onCurrentGatt(callbackGatt) {
                    val op = activeOperation ?: return@onCurrentGatt
                    if (op.isRead || op.uuid != characteristic.uuid) return@onCurrentGatt
                    val error = if (status == BluetoothGatt.GATT_SUCCESS) null else "GATT 写入失败，请检查设备配对与加密状态。"
                    takeGattOperation()?.complete?.invoke(null, error)
                }
            }
        }

        private fun completeServiceDiscovery(callbackGatt: BluetoothGatt, status: Int) {
            if (status != BluetoothGatt.GATT_SUCCESS || !isBonded(callbackGatt)) {
                failConnect("服务发现失败或蓝牙配对已失效。"); return
            }
            val service = callbackGatt.getService(UUID_SERVICE) ?: run { failConnect("未找到温控器协议服务。"); return }
            val found = listOf(UUID_CONFIG, UUID_WIFI, UUID_STATUS, UUID_CONTROL).mapNotNull { uuid ->
                service.getCharacteristic(uuid)?.let { uuid to it }
            }.toMap()
            if (found.size != 4) { failConnect("温控器 GATT 特征不完整。"); return }
            val requiredProperties = BluetoothGattCharacteristic.PROPERTY_READ or BluetoothGattCharacteristic.PROPERTY_WRITE
            if ((found[UUID_CONFIG]!!.properties and requiredProperties) != requiredProperties ||
                (found[UUID_STATUS]!!.properties and requiredProperties) != requiredProperties) {
                failConnect("CONFIG 和 STATUS 必须可读可写。"); return
            }
            chars = found
            readJson(UUID_CONFIG) { config, error ->
                if (callbackGatt !== gatt) return@readJson
                if (error != null || config?.optInt("schemaVersion") != 1) {
                    failConnect(error ?: "配置快照格式无效。"); return@readJson
                }
                val completion = connectCallback
                connectCallback = null
                completion?.invoke(null)
                val name = try { callbackGatt.device.name } catch (_: SecurityException) { null }
                emitEvent("connected", JSONObject().put("id", callbackGatt.device.address).put("name", name ?: "温控器"))
            }
        }

        private fun handleRead(callbackGatt: BluetoothGatt, uuid: UUID, bytes: ByteArray?, status: Int) {
            onCurrentGatt(callbackGatt) {
                val op = activeOperation ?: return@onCurrentGatt
                if (!op.isRead || op.uuid != uuid) return@onCurrentGatt
                val error = if (status == BluetoothGatt.GATT_SUCCESS && bytes != null && isBonded(callbackGatt)) null
                    else "GATT 读取失败，请确认设备已配对并加密。"
                takeGattOperation()?.complete?.invoke(if (error == null) bytes else null, error)
            }
        }

        fun readJson(uuid: UUID, completion: (JSONObject?, String?) -> Unit) {
            enqueueTransaction {
                if (!ready(uuid)) { completion(null, "\u8bf7\u5148\u914d\u5bf9\u5e76\u8fde\u63a5\u8bbe\u5907\u3002"); finishTransaction(); return@enqueueTransaction }
                val resultBytes = ByteArrayOutputStream()
                rawWrite(uuid, byteArrayOf(0x03)) { writeError ->
                    if (writeError != null) { completion(null, writeError); finishTransaction(); return@rawWrite }
                    fun readNext() {
                        rawRead(uuid) { frame, readError ->
                            if (readError != null || frame == null) { completion(null, readError ?: "GATT \u8bfb\u53d6\u5931\u8d25\u3002"); finishTransaction(); return@rawRead }
                            if (frame.size !in 2..20 || (frame[0] != 0x04.toByte() && frame[0] != 0x05.toByte())) {
                                completion(null, "\u8bbe\u5907\u8fd4\u56de\u7684\u5206\u7247\u5e27\u65e0\u6548\u3002"); finishTransaction(); return@rawRead
                            }
                            resultBytes.write(frame, 1, frame.size - 1)
                            if (resultBytes.size() > jsonLimit(uuid)) { completion(null, "\u8bbe\u5907\u8fd4\u56de\u6570\u636e\u8d85\u8fc7 ${jsonLimit(uuid)} \u5b57\u8282\u3002"); finishTransaction(); return@rawRead }
                            if (frame[0] == 0x04.toByte()) { readNext(); return@rawRead }
                            try {
                                val json = JSONObject(String(resultBytes.toByteArray(), StandardCharsets.UTF_8))
                                if (json.optInt("schemaVersion") != 1) throw IllegalArgumentException()
                                completion(json, null)
                            } catch (_: Exception) { completion(null, "\u8bbe\u5907\u8fd4\u56de\u7684 JSON \u683c\u5f0f\u6216\u7248\u672c\u65e0\u6548\u3002") }
                            finishTransaction()
                        }
                    }
                    readNext()
                }
            }
        }

        fun publishStatus(status: JSONObject) {
            if (status.optInt("schemaVersion") != 1) return
            latestStatus = status
            emitEvent("status", status)
        }

        fun writeJson(uuid: UUID, json: JSONObject, completion: (String?) -> Unit) {
            val bytes = json.toString().toByteArray(StandardCharsets.UTF_8)
            val limit = jsonLimit(uuid)
            if (bytes.isEmpty() || bytes.size > limit) { completion("JSON \u5199\u5165\u957f\u5ea6\u5fc5\u987b\u4e3a 1\u2013$limit \u5b57\u8282\u3002"); return }
            enqueueTransaction {
                if (!ready(uuid)) { completion("\u8bf7\u5148\u914d\u5bf9\u5e76\u8fde\u63a5\u8bbe\u5907\u3002"); finishTransaction(); return@enqueueTransaction }
                val header = byteArrayOf(0x01, (bytes.size and 0xff).toByte(), ((bytes.size ushr 8) and 0xff).toByte())
                rawWrite(uuid, header) { headerError ->
                    if (headerError != null) { completion(headerError); finishTransaction(); return@rawWrite }
                    var offset = 0
                    fun writeNext() {
                        val count = minOf(19, bytes.size - offset)
                        val frame = ByteArray(count + 1)
                        frame[0] = 0x02
                        System.arraycopy(bytes, offset, frame, 1, count)
                        offset += count
                        rawWrite(uuid, frame) { frameError ->
                            if (frameError != null) { completion(frameError); finishTransaction() }
                            else if (offset < bytes.size) writeNext()
                            else { completion(null); finishTransaction() }
                        }
                    }
                    writeNext()
                }
            }
        }

        private fun isBonded(connection: BluetoothGatt): Boolean = try {
            connection.device.bondState == BluetoothDevice.BOND_BONDED
        } catch (_: SecurityException) { false }

        private fun ready(uuid: UUID): Boolean =
            chars.containsKey(uuid) && gatt?.let(::isBonded) == true

        /** 协议为每个特征规定的 JSON 上限，见 protocol/README.md。 */
        private fun jsonLimit(uuid: UUID): Int = when (uuid) {
            UUID_CONFIG -> 4096
            UUID_WIFI -> 256
            UUID_CONTROL -> 256
            UUID_STATUS -> 1024
            else -> 65535
        }

        private fun enqueueTransaction(transaction: () -> Unit) {
            transactionQueue.addLast(transaction)
            runNextTransaction()
        }

        private fun runNextTransaction() {
            if (transactionActive || transactionQueue.isEmpty()) return
            transactionActive = true
            transactionQueue.removeFirst().invoke()
        }

        private fun finishTransaction() {
            if (!transactionActive) return
            transactionActive = false
            runNextTransaction()
        }

        private fun takeGattOperation(): GattOperation? {
            val operation = activeOperation ?: return null
            activeOperation = null
            mainHandler.removeCallbacks(operation.timeout)
            return operation
        }

        private fun startGattOperation(
            uuid: UUID,
            isRead: Boolean,
            startError: String,
            completion: (ByteArray?, String?) -> Unit,
            start: (BluetoothGatt, BluetoothGattCharacteristic) -> Boolean
        ) {
            val connection = gatt
            val characteristic = chars[uuid]
            if (connection == null || characteristic == null || !isBonded(connection)) {
                completion(null, "请先配对并连接设备。"); return
            }
            val operation = GattOperation(uuid, isRead, completion) { expired ->
                if (activeOperation !== expired || gatt !== connection) return@GattOperation
                // 回调不携带请求 ID。关闭旧连接，避免迟到回调被误认为同一特征上的下一笔操作。
                closeGatt("GATT 操作超时，蓝牙已断开，请重新连接后重试。")
                emitEvent("disconnected", JSONObject())
            }
            activeOperation = operation
            val started = try { start(connection, characteristic) } catch (_: Exception) { false }
            if (started) mainHandler.postDelayed(operation.timeout, GATT_OPERATION_TIMEOUT_MS)
            else takeGattOperation()?.complete?.invoke(null, startError)
        }

        private fun rawWrite(uuid: UUID, bytes: ByteArray, completion: (String?) -> Unit) {
            if (bytes.isEmpty() || bytes.size > 20) { completion("GATT 分片长度必须为 1–20 字节。"); return }
            startGattOperation(uuid, false, "无法开始 GATT 写入。", { _, error -> completion(error) }) { connection, characteristic ->
                characteristic.writeType = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
                characteristic.value = bytes
                connection.writeCharacteristic(characteristic)
            }
        }

        private fun rawRead(uuid: UUID, completion: (ByteArray?, String?) -> Unit) {
            startGattOperation(uuid, true, "无法读取设备快照。", completion) { connection, characteristic ->
                connection.readCharacteristic(characteristic)
            }
        }

        private fun closeGatt(message: String, requestDisconnect: Boolean = true) {
            val old = gatt
            gatt = null
            chars = emptyMap()
            latestStatus = null
            val operation = takeGattOperation()
            val completion = connectCallback
            connectCallback = null
            if (requestDisconnect) try { old?.disconnect() } catch (_: Exception) { }
            try { old?.close() } catch (_: Exception) { }
            completion?.invoke(message)
            // 事务收到错误后会收尾；队列中的请求因连接已清除而逐个失败返回。
            operation?.complete?.invoke(null, message)
        }

        fun disconnect() {
            stopScan()
            val bondCallback = pendingConnect
            pendingConnect = null
            pendingBondDevice = null
            closeGatt("蓝牙已断开。")
            bondCallback?.invoke("蓝牙配对已取消。")
            emitEvent("disconnected", JSONObject())
        }

        fun close() = disconnect()
    }

    companion object {
        private const val GATT_OPERATION_TIMEOUT_MS = 10_000L
        private const val REQUEST_BLUETOOTH = 7401
        private const val REQUEST_FILE_PICKER = 7402
        private val UUID_SERVICE = UUID.fromString("a34f0000-7b8c-4d1a-9e22-6f83e0d10000")
        private val UUID_CONFIG = UUID.fromString("a34f0001-7b8c-4d1a-9e22-6f83e0d10000")
        private val UUID_WIFI = UUID.fromString("a34f0002-7b8c-4d1a-9e22-6f83e0d10000")
        private val UUID_STATUS = UUID.fromString("a34f0003-7b8c-4d1a-9e22-6f83e0d10000")
        private val UUID_CONTROL = UUID.fromString("a34f0004-7b8c-4d1a-9e22-6f83e0d10000")

    }
}









