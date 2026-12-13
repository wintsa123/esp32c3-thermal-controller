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
import android.bluetooth.BluetoothStatusCodes
import android.bluetooth.le.ScanCallback
import android.bluetooth.le.ScanFilter
import android.bluetooth.le.ScanResult
import android.bluetooth.le.ScanSettings
import android.content.ActivityNotFoundException
import android.content.BroadcastReceiver
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.PackageManager
import android.graphics.Color
import android.net.ConnectivityManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.ParcelUuid
import android.provider.Settings
import android.view.View
import android.view.WindowInsets
import android.webkit.JavascriptInterface
import android.webkit.RenderProcessGoneDetail
import android.webkit.WebChromeClient
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.ValueCallback
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import android.window.OnBackInvokedDispatcher
import org.json.JSONArray
import org.json.JSONException
import org.json.JSONObject
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.IOException
import java.net.HttpURLConnection
import java.net.SocketTimeoutException
import java.nio.charset.StandardCharsets
import java.time.Instant
import java.util.Base64
import java.util.UUID
import java.util.concurrent.Executors
import kotlin.math.roundToInt

class MainActivity : Activity() {
    private lateinit var webView: WebView
    private lateinit var webRoot: FrameLayout
    private lateinit var ble: BleClient
    private lateinit var hotspotWifi: HotspotWifi
    // Android 13+ 自动连接 Wi-Fi 需要 NEARBY_WIFI_DEVICES；把权限结果接回当前桥接请求。
    private var wifiPermissionContinuation: (() -> Unit)? = null
    private var wifiPermissionRequestId: String? = null
    private val onlineUpdates by lazy { OnlineUpdates(applicationContext) }
    private val updateExecutor = Executors.newSingleThreadExecutor()
    private var updateBusy = false
    private var webTrial: OnlineUpdates.Artifact? = null
    private var webFallback: Runnable? = null
    private var pageWasForegrounded = false
    private var deferredWeb: OnlineUpdates.Artifact? = null
    @Volatile private var webPage = LocalPage(UUID.randomUUID().toString(), null)

    private data class LocalPage(val id: String, val artifact: OnlineUpdates.Artifact?) {
        val prefix = "/page/$id/"
        val url = "$WEB_ORIGIN${prefix}index.html?pageId=$id"
    }
    private val mainHandler = Handler(Looper.getMainLooper())
    private val ioExecutor = Executors.newFixedThreadPool(2)
    private val appLogs = ArrayDeque<String>()
    private val outputSetupPreferences by lazy { getSharedPreferences("output_setup", MODE_PRIVATE) }
    private val thermalSchemePreferences by lazy { getSharedPreferences("thermal_schemes", MODE_PRIVATE) }
    private val thermalSchemeExecutor = Executors.newSingleThreadExecutor()
    private var permissionContinuation: (() -> Unit)? = null
    private var fileChooserCallback: ValueCallback<Array<Uri>>? = null
    private var pageReady = false
    // 日志与温控 JSON 共用一个系统保存器，防止两个结果回调互相覆盖。
    private var pendingDocumentExport: DocumentExport? = null
    private var firmwareUploadActive = false
    // 中止标志与阶段标志由主线程（dispatch）写、上传线程读，用 @Volatile 保证可见性。
    @Volatile private var uploadCancelRequested = false
    // 字节已全部发完：设备正在校验并切换启动分区，此阶段不接受中止。
    @Volatile private var uploadFlushPhase = false
    @Volatile private var wifiUpload: WifiOtaClient? = null
    // 运行记录接口一次只处理一个请求：串行化避免用户连续点按记录时把设备热点压满。
    private var recordsBusy = false
    // 蓝牙直传目前没有接线到 dispatch（见 cancelUpload 的说明），保留引用以便接入后复用同一中止动作。
    @Volatile private var bleUpload: BleOtaTransfer? = null
    private var pendingInsets: Pair<Int, Int>? = null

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
        configureEdgeToEdge()
        configureBackNavigation()
        ble = BleClient()
        hotspotWifi = HotspotWifi(this, { message -> appendAppLog(message) }, { event -> emitEvent("hotspotWifi", event) })
        appendAppLog("App 诊断日志开始。")
        val bondFilter = IntentFilter(BluetoothDevice.ACTION_BOND_STATE_CHANGED)
        // 配对状态是受保护的系统广播，但可能由独立 UID 的蓝牙进程发送。
        if (Build.VERSION.SDK_INT >= 33) registerReceiver(bondReceiver, bondFilter, Context.RECEIVER_EXPORTED)
        else registerReceiver(bondReceiver, bondFilter)

        webRoot = FrameLayout(this).apply { setBackgroundColor(WINDOW_BACKGROUND) }
        attachWebView()
        webRoot.setOnApplyWindowInsetsListener { _, insets ->
            val (top, bottom) = systemBarInsets(insets)
            pendingInsets = top to bottom
            if (pageReady) injectSafeAreaInsets(top, bottom)
            insets
        }
        setContentView(webRoot)
        webRoot.requestApplyInsets()
        openLocalPage(onlineUpdates.startWeb())
    }

    private fun attachWebView() {
        val webView = WebView(this)
        webView.settings.apply {
            javaScriptEnabled = true
            domStorageEnabled = false
            allowFileAccess = false
            allowContentAccess = true // 文件选择器需要读取用户明确选取的 content:// 文件。
            allowFileAccessFromFileURLs = false
            allowUniversalAccessFromFileURLs = false
            javaScriptCanOpenWindowsAutomatically = false
            setSupportMultipleWindows(false)
            mixedContentMode = android.webkit.WebSettings.MIXED_CONTENT_NEVER_ALLOW
        }
        webView.addJavascriptInterface(NativeBridge(webView), "AndroidBridge")
        webView.setBackgroundColor(WINDOW_BACKGROUND)
        webView.webChromeClient = object : WebChromeClient() {
            override fun onShowFileChooser(
                webView: WebView?,
                filePathCallback: ValueCallback<Array<Uri>>?,
                fileChooserParams: FileChooserParams?
            ): Boolean {
                if (filePathCallback == null || fileChooserParams == null) return false
                if (fileChooserCallback != null || pendingDocumentExport != null) {
                    filePathCallback.onReceiveValue(null)
                    return true
                }
                fileChooserCallback = filePathCallback
                try {
                    // 本地固件改走系统文档界面：ACTION_OPEN_DOCUMENT 会把 OEM 的“文件管理”或系统
                    // DocumentsUI 拉到前台；解析不到再回退 ACTION_GET_CONTENT，最后才用 Chromium
                    // 依据 input accept 生成的默认 Intent。
                    startActivityForResult(filePickerIntent(fileChooserParams), REQUEST_FILE_PICKER)
                } catch (_: Exception) {
                    fileChooserCallback = null
                    filePathCallback.onReceiveValue(null)
                }
                return true
            }
        }
        webView.webViewClient = object : WebViewClient() {
            // 页面不允许自行导航。只有原生代码能切换已校验的页面版本。
            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest) = true

            override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse =
                localWebResource(request)

            override fun onPageFinished(view: WebView, url: String?) {
                if (view !== this@MainActivity.webView || url != webPage.url) return
                pendingInsets?.let { (top, bottom) -> injectSafeAreaInsets(top, bottom) }
            }

            override fun onRenderProcessGone(view: WebView, detail: RenderProcessGoneDetail): Boolean {
                webRoot.removeView(view)
                view.destroy()
                if (view !== this@MainActivity.webView || isDestroyed) return true
                fileChooserCallback?.onReceiveValue(null); fileChooserCallback = null
                val wasTrial = webTrial != null
                val failed = webTrial ?: webPage.artifact
                if (wasTrial && failed != null) onlineUpdates.rejectTrial(failed)
                ble.disconnect()
                attachWebView()
                if (failed != null) appendAppLog("[更新] HTML 渲染器退出，已回退页面。")
                openLocalPage(if (wasTrial) onlineUpdates.activeWeb() else null)
                return true
            }
        }
        this.webView = webView
        webRoot.addView(webView, FrameLayout.LayoutParams(-1, -1))
    }

    // 文件选择：优先系统文档界面（ACTION_OPEN_DOCUMENT + CATEGORY_OPENABLE），OPPO/华为/小米的
    // 文件管理与系统 DocumentsUI 都注册了它；无法解析时回退 ACTION_GET_CONTENT，两者都不可用才用
    // Chromium 依据 input accept 生成的默认 Intent。返回的 content:// Uri 由 WebView 通过
    // contentResolver 读取（WebSettings.allowContentAccess = true），原生不需要打开文件流。
    private fun filePickerIntent(params: WebChromeClient.FileChooserParams): Intent {
        val mimeTypes = arrayOf("application/octet-stream", "application/zip", "*/*")
        for (action in listOf(Intent.ACTION_OPEN_DOCUMENT, Intent.ACTION_GET_CONTENT)) {
            val candidate = Intent(action).apply {
                addCategory(Intent.CATEGORY_OPENABLE)
                type = "*/*"
                putExtra(Intent.EXTRA_MIME_TYPES, mimeTypes)
            }
            if (candidate.resolveActivity(packageManager) != null) return candidate
        }
        return params.createIntent()
    }

    private fun localWebResource(request: WebResourceRequest): WebResourceResponse {
        val page = webPage
        val uri = request.url
        val path = uri.encodedPath.orEmpty()
        val name = path.removePrefix(page.prefix)
        val mime = WEB_RESOURCES[name]
        if (request.method == "GET" && uri.scheme == "https" && uri.encodedAuthority == WEB_HOST &&
            path.startsWith(page.prefix) && mime != null && (!request.isForMainFrame || uri.toString() == page.url) &&
            (if (name == "index.html") request.isForMainFrame else uri.query == null)) {
            try {
                val input = page.artifact?.let { File(onlineUpdates.webDir(it), name).inputStream() } ?: assets.open(name)
                return WebResourceResponse(mime, "UTF-8", 200, "OK", WEB_HEADERS, input)
            } catch (_: IOException) { /* 不允许把缺失资源转发到公网。 */ }
        }
        return WebResourceResponse("text/plain", "UTF-8", 404, "Not Found", WEB_HEADERS, ByteArrayInputStream(ByteArray(0)))
    }

    private fun openLocalPage(chosen: OnlineUpdates.Artifact?) {
        webFallback?.let(mainHandler::removeCallbacks)
        webFallback = null
        val selected = if (chosen != null && !onlineUpdates.beginTrial(chosen)) null else chosen
        webTrial = selected
        pageReady = false
        webPage = LocalPage(UUID.randomUUID().toString(), selected)
        // 对下载页面做就绪握手；启动脚本损坏或重新启动时不会卡在空白页。
        selected?.let { asset ->
            webFallback = Runnable {
                onlineUpdates.rejectTrial(asset)
                appendAppLog("[更新] HTML 页面未就绪，已回退。")
                openLocalPage(onlineUpdates.activeWeb())
            }.also { mainHandler.postDelayed(it, WEB_READY_TIMEOUT_MS) }
        }
        webView.loadUrl(webPage.url)
    }

    override fun onStart() {
        super.onStart()
        if (pageWasForegrounded && pageReady) {
            val pending = onlineUpdates.pendingWeb(webPage.artifact)
            if (pending != null && pending == deferredWeb && canRefreshPage()) refreshWeb(pending)
            else emitEvent("updateForeground", JSONObject())
        }
        pageWasForegrounded = true
    }

    private fun canRefreshPage() = !updateBusy && !firmwareUploadActive &&
        pendingDocumentExport == null && fileChooserCallback == null && permissionContinuation == null

    private fun refreshWeb(asset: OnlineUpdates.Artifact) {
        deferredWeb = null
        ble.disconnect()
        openLocalPage(asset)
    }

    /** 让 WebView 铺满整个窗口（含状态栏与手势条区域），页面再用 CSS 安全区让开系统栏。 */
    private fun configureEdgeToEdge() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            window.setDecorFitsSystemWindows(false)
        } else {
            @Suppress("DEPRECATION")
            window.decorView.systemUiVisibility = View.SYSTEM_UI_FLAG_LAYOUT_STABLE or
                View.SYSTEM_UI_FLAG_LAYOUT_FULLSCREEN or
                View.SYSTEM_UI_FLAG_LAYOUT_HIDE_NAVIGATION
        }
        window.statusBarColor = Color.TRANSPARENT
        window.navigationBarColor = Color.TRANSPARENT
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            window.isStatusBarContrastEnforced = false
            window.isNavigationBarContrastEnforced = false
        }
    }

    private fun configureBackNavigation() {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU) return
        onBackInvokedDispatcher.registerOnBackInvokedCallback(
            OnBackInvokedDispatcher.PRIORITY_DEFAULT
        ) { handleBack() }
    }

    @Deprecated("API 33 以下走系统返回回调；API 33 及以上改由 OnBackInvokedCallback 接管。")
    override fun onBackPressed() {
        handleBack()
    }

    /** 返回键先让页面从“设置”退回“调速”；页面返回 true 表示已消费，否则结束应用。 */
    private fun handleBack() {
        if (!::webView.isInitialized) { finish(); return }
        webView.evaluateJavascript(
            "(window.thermoTabs && window.thermoTabs.back) ? window.thermoTabs.back() : false"
        ) { result -> if (result?.contains("true") != true) finish() }
    }

    private fun systemBarInsets(insets: WindowInsets): Pair<Int, Int> {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
            val bars = insets.getInsets(WindowInsets.Type.systemBars() or WindowInsets.Type.displayCutout())
            return bars.top to bars.bottom
        }
        @Suppress("DEPRECATION")
        val windowTop = insets.systemWindowInsetTop
        @Suppress("DEPRECATION")
        val windowBottom = insets.systemWindowInsetBottom
        val cutoutTop = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) insets.displayCutout?.safeInsetTop ?: 0 else 0
        val cutoutBottom = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) insets.displayCutout?.safeInsetBottom ?: 0 else 0
        return maxOf(windowTop, cutoutTop) to maxOf(windowBottom, cutoutBottom)
    }

    /** 设备像素换算成 CSS px（页面 viewport 为 width=device-width），再写入页面根元素的 --safe-* 变量。 */
    private fun injectSafeAreaInsets(topPx: Int, bottomPx: Int) {
        if (!::webView.isInitialized) return
        val density = resources.displayMetrics.density.takeIf { it > 0f } ?: 1f
        val top = (topPx / density).roundToInt()
        val bottom = (bottomPx / density).roundToInt()
        val script = "document.documentElement.style.setProperty('--safe-top','${top}px');" +
            "document.documentElement.style.setProperty('--safe-bottom','${bottom}px');"
        webView.evaluateJavascript(script, null)
    }

    override fun onDestroy() {
        try { unregisterReceiver(bondReceiver) } catch (_: IllegalArgumentException) { }
        hotspotWifi.close()
        ble.close()
        ioExecutor.shutdownNow()
        updateExecutor.shutdownNow()
        thermalSchemeExecutor.shutdown()
        webFallback?.let(mainHandler::removeCallbacks)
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
            needed += Manifest.permission.ACCESS_COARSE_LOCATION
            needed += Manifest.permission.ACCESS_FINE_LOCATION
        }
        if (needed.isEmpty()) continuation()
        else {
            permissionContinuation = continuation
            requestPermissions(needed.toTypedArray(), REQUEST_BLUETOOTH)
        }
    }

    /**
     * Android 13+ 的 Wi-Fi 连接 API 需要 NEARBY_WIFI_DEVICES 运行时权限；旧版本没有该权限，
     * 旧 Wi-Fi 路径所需的定位/状态权限已在蓝牙扫描与 Manifest 中覆盖，失败时由 HotspotWifi 返回可读错误。
     */
    private fun ensureWifiPermission(requestId: String, continuation: () -> Unit) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            checkSelfPermission(Manifest.permission.NEARBY_WIFI_DEVICES) != PackageManager.PERMISSION_GRANTED) {
            wifiPermissionContinuation = continuation
            wifiPermissionRequestId = requestId
            requestPermissions(arrayOf(Manifest.permission.NEARBY_WIFI_DEVICES), REQUEST_WIFI_PERMISSIONS)
        } else {
            continuation()
        }
    }

    @Deprecated("Required for the minSdk legacy Bluetooth permission flow")
    override fun onRequestPermissionsResult(requestCode: Int, permissions: Array<out String>, grantResults: IntArray) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQUEST_WIFI_PERMISSIONS) {
            val continuation = wifiPermissionContinuation
            val requestId = wifiPermissionRequestId
            wifiPermissionContinuation = null
            wifiPermissionRequestId = null
            val granted = grantResults.isNotEmpty() && grantResults.all { it == PackageManager.PERMISSION_GRANTED }
            if (granted) continuation?.invoke()
            else if (requestId != null) result(requestId, false, "需要“附近的设备”权限才能自动连接设备热点。")
            return
        }
        if (requestCode != REQUEST_BLUETOOTH) return
        val continuation = permissionContinuation
        permissionContinuation = null
        val granted = if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S) {
            // 旧版 BLE 扫描仍必须获得精确定位；仅授予粗略定位不能继续。
            checkSelfPermission(Manifest.permission.ACCESS_FINE_LOCATION) == PackageManager.PERMISSION_GRANTED
        } else {
            grantResults.all { it == PackageManager.PERMISSION_GRANTED }
        }
        if (grantResults.isNotEmpty() && granted) continuation?.invoke()
        else emitEvent("error", JSONObject().put("message", "蓝牙权限未授予，无法扫描或连接设备。"))
    }

    @Deprecated("Required for the WebView file chooser and document export")
    override fun onActivityResult(requestCode: Int, resultCode: Int, data: Intent?) {
        if (requestCode == REQUEST_FILE_PICKER) {
            val callback = fileChooserCallback
            fileChooserCallback = null
            callback?.onReceiveValue(WebChromeClient.FileChooserParams.parseResult(resultCode, data))
            return
        }
        if (requestCode == REQUEST_DOCUMENT_EXPORT) {
            completeDocumentExport(resultCode, data?.data)
            return
        }
        super.onActivityResult(requestCode, resultCode, data)
    }
    private inner class NativeBridge(private val source: WebView) {
        @JavascriptInterface
        fun updateApiVersion(): Int = 1

        @JavascriptInterface
        fun thermalApiVersion(): Int = 1

        @JavascriptInterface
        fun recordsApiVersion(): Int = 1

        @JavascriptInterface
        fun wifiApiVersion(): Int = 1

        @JavascriptInterface
        fun systemApiVersion(): Int = 1

        @JavascriptInterface
        fun invoke(action: String, payloadJson: String, requestId: String) {
            // WebView JS 接口运行在线程池中；UI 与 GATT 状态统一回到主线程。
            mainHandler.post {
                if (isDestroyed || source !== webView || webView.url != webPage.url) return@post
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
            "authorizeOTA" -> authorizeOta(requestId)
            "setWifiHotspot" -> {
                val enabled = payload.opt("enabled") as? Boolean
                if (enabled == null) result(requestId, false, "热点开关必须是布尔值。")
                else if (firmwareUploadActive) result(requestId, false, "固件升级中，暂不能切换设备热点。")
                else {
                    val command = JSONObject().put("schemaVersion", 1).put("op", "wifi.setEnabled").put("enabled", enabled)
                    ble.writeJson(UUID_CONTROL, command) { error ->
                        if (error == null) result(requestId, true, JSONObject()) else result(requestId, false, error)
                    }
                }
            }
            "uploadFirmware" -> uploadFirmware(payload, requestId, online = false)
            "uploadDownloadedFirmware" -> uploadFirmware(payload, requestId, online = true)
            "cancelUpload" -> cancelUpload(requestId)
            "connectHotspot" -> {
                val ssid = payload.opt("ssid") as? String
                val password = payload.opt("password") as? String
                val ipv4 = payload.opt("ipv4") as? String ?: ""
                when {
                    firmwareUploadActive -> result(requestId, false, "固件升级中，暂不能切换 Wi-Fi。")
                    ssid.isNullOrBlank() || password.isNullOrBlank() -> result(requestId, false, "设备热点凭据无效。")
                    else -> ensureWifiPermission(requestId) {
                        appendAppLog("[热点] 收到自动连接设备热点请求。")
                        hotspotWifi.connect(ssid, password, ipv4) { error ->
                            if (error == null) result(requestId, true, JSONObject().put("ssid", ssid))
                            else result(requestId, false, error)
                        }
                    }
                }
            }
            "disconnectHotspot" -> {
                hotspotWifi.disconnect()
                result(requestId, true, JSONObject())
            }
            "hotspotWifiState" -> result(requestId, true,
                hotspotWifi.state(payload.opt("ipv4") as? String ?: ""))
            "openWifiSettings" -> {
                try {
                    startActivity(Intent(Settings.ACTION_WIFI_SETTINGS))
                    result(requestId, true, JSONObject())
                } catch (_: ActivityNotFoundException) {
                    result(requestId, false, "无法打开系统 Wi-Fi 设置。")
                } catch (_: Exception) {
                    result(requestId, false, "无法打开系统 Wi-Fi 设置。")
                }
            }
            "rebootDevice" -> {
                if (firmwareUploadActive) result(requestId, false, "固件升级中，不能重启设备。")
                else {
                    val command = JSONObject().put("schemaVersion", 1).put("op", "system.reboot")
                    ble.writeJson(UUID_CONTROL, command) { error ->
                        if (error == null) result(requestId, true,
                            JSONObject().put("message", "设备正在重启，请稍后重新连接蓝牙。"))
                        else result(requestId, false, error)
                    }
                }
            }
            "setRebootSchedule" -> {
                val enabled = payload.opt("enabled") as? Boolean
                val mode = payload.optString("mode").takeIf { it == "daily" || it == "weekly" }
                val weekday = payload.optInt("weekday", -1)
                val hour = payload.optInt("hour", -1)
                val minute = payload.optInt("minute", -1)
                val delaySeconds = payload.optLong("delaySeconds", -1)
                when {
                    firmwareUploadActive -> result(requestId, false, "固件升级中，暂不能修改定时重启。")
                    enabled == null || mode == null || weekday !in 0..6 || hour !in 0..23 ||
                        minute !in 0..59 || delaySeconds !in 1..1_209_600L ->
                        result(requestId, false, "定时重启参数无效。")
                    else -> {
                        val command = JSONObject()
                            .put("schemaVersion", 1)
                            .put("op", "reboot.schedule")
                            .put("enabled", enabled)
                            .put("mode", mode)
                            .put("weekday", weekday)
                            .put("hour", hour)
                            .put("minute", minute)
                            .put("delaySeconds", delaySeconds)
                        ble.writeJson(UUID_CONTROL, command) { error ->
                            if (error == null) result(requestId, true, JSONObject())
                            else result(requestId, false, error)
                        }
                    }
                }
            }
            "updatePageReady", "getUpdateState", "checkUpdates", "downloadUpdate", "deferHtmlUpdate",
            "applyHtmlUpdate", "installDownloadedApk" -> handleUpdates(action, payload, requestId)
            "loadAppLogs" -> {
                val text = synchronized(appLogs) { appLogs.joinToString("\n") }
                result(requestId, true, JSONObject().put("text", text))
            }
            "exportAppLogs" -> exportAppLogs(requestId, payload.opt("text") as? String)
            "getThermalCapabilities" -> result(requestId, true, JSONObject().put("supported", ble.supportsThermal()))
            "readThermalHistory" -> readThermalHistory(requestId, payload.opt("output") as? String)
            "fetchRecords" -> fetchRecords(requestId, payload)
            "fetchRecord" -> fetchRecord(requestId, payload)
            "replaceThermalCurves" -> writeThermalCommand(requestId, UUID_CONFIG,
                ThermalBridgePayloads.curvesCommand(payload.optJSONArray("groups")), "曲线分组或节点格式无效。")
            "setTemporaryFan" -> writeThermalCommand(requestId, UUID_CONTROL,
                ThermalBridgePayloads.fanCommand(payload), "临时控制只支持风扇 A/B 的自检、满速或恢复自动。")
            "copyToClipboard" -> copyToClipboard(requestId, payload.opt("text") as? String)
            "copyThermalJson" -> copyThermalJson(requestId, payload.opt("text"))
            "saveThermalJson" -> saveThermalJson(requestId, payload.opt("text"))
            "loadThermalSchemes" -> loadThermalSchemes(requestId, payload.opt("deviceId") as? String)
            "saveThermalSchemes" -> saveThermalSchemes(requestId, payload.opt("deviceId") as? String,
                payload.optJSONArray("schemes"))
            "loadOutputSetup" -> loadOutputSetup(payload.opt("deviceId") as? String, requestId)
            "saveOutputSetup" -> saveOutputSetup(payload.opt("deviceId") as? String, payload.optJSONObject("outputs"), requestId)
            else -> result(requestId, false, "不支持的原生操作。")
        }
    }

    private fun handleUpdates(action: String, payload: JSONObject, requestId: String) {
        if (payload.optString("pageId") != webPage.id) {
            result(requestId, false, "页面已刷新，请重试。")
            return
        }
        val page = webPage.artifact
        val firmware = ble.currentFirmwareVersion()
        when (action) {
            "updatePageReady" -> {
                pageReady = true
                webFallback?.let(mainHandler::removeCallbacks)
                webFallback = null
                webTrial?.let { trial ->
                    if (!onlineUpdates.acceptTrial(trial)) {
                        onlineUpdates.rejectTrial(trial)
                        webTrial = null
                        openLocalPage(onlineUpdates.activeWeb())
                        result(requestId, false, "HTML 页面无法启用，已恢复上一版本。")
                        return
                    }
                }
                webTrial = null
                checkUpdates(requestId, page, firmware)
            }
            "checkUpdates" -> checkUpdates(requestId, page, firmware)
            "getUpdateState" -> result(requestId, true, onlineUpdates.snapshot(page, firmware))
            "downloadUpdate" -> {
                val kind = payload.optString("kind")
                val revision = payload.optInt("revision", -1)
                val version = payload.optString("version")
                if (kind !in setOf("apk", "html", "firmware") || revision < 0 || version.isBlank()) {
                    result(requestId, false, "更新版本信息无效，请重新检查。")
                    return
                }
                runUpdateTask(requestId, "正在下载更新…") {
                    val asset = onlineUpdates.download(kind, revision, version, page, firmware,
                        force = payload.optBoolean("force")) { percent ->
                        emitEvent("updateProgress", JSONObject().put("kind", kind).put("percent", percent))
                    }
                    emitEvent("updateDownloaded", JSONObject()
                        .put("kind", asset.kind)
                        .put("version", asset.version)
                        .put("revision", asset.revision)
                        .put("sha256", asset.hash))
                    onlineUpdates.snapshot(page, firmware).put("downloadedKind", asset.kind)
                }
            }
            "deferHtmlUpdate" -> {
                deferredWeb = onlineUpdates.pendingWeb(page)
                if (deferredWeb == null) result(requestId, false, "没有可应用的 HTML 更新。")
                else result(requestId, true, JSONObject().put("pending", true).put("applyOn", "next-foreground"))
            }
            "applyHtmlUpdate" -> {
                val pending = onlineUpdates.pendingWeb(page)
                when {
                    !canRefreshPage() -> result(requestId, false, "请等待当前任务结束后再刷新。")
                    pending == null -> result(requestId, false, "没有可应用的 HTML 更新。")
                    else -> {
                        result(requestId, true, JSONObject().put("restarting", true))
                        mainHandler.post { if (!isFinishing && !isDestroyed && canRefreshPage()) refreshWeb(pending) }
                    }
                }
            }
            "installDownloadedApk" -> installDownloadedApk(requestId)
        }
    }

    private fun checkUpdates(requestId: String, page: OnlineUpdates.Artifact?, firmware: String?) {
        runUpdateTask(requestId, "正在检查更新…") {
            val snapshot = onlineUpdates.check(page, firmware)
            if (listOf("apk", "html", "firmware").any { kind ->
                    snapshot.optJSONObject(kind)?.optBoolean("compatible") == true
                }) {
                emitEvent("updateAvailable", JSONObject().put("state", snapshot))
            }
            snapshot
        }
    }

    private fun runUpdateTask(requestId: String, label: String, task: () -> JSONObject) {
        if (updateBusy || firmwareUploadActive) {
            result(requestId, false, "已有更新或固件上传任务正在进行。")
            return
        }
        updateBusy = true
        updateExecutor.execute {
            val outcome = runCatching(task)
            mainHandler.post {
                updateBusy = false
                if (isDestroyed) return@post
                outcome.onSuccess { result(requestId, true, it) }
                    .onFailure { error ->
                        val message = when (error) {
                            is UpdateFailure -> error.message ?: "更新任务失败。"
                            is IOException -> "无法读取服务器或本地更新文件，请检查网络及手机存储后重试。"
                            else -> "无法验证更新数据，请查看应用日志。"
                        }
                        appendAppLog("[更新] $label${error.javaClass.simpleName}。")
                        result(requestId, false, message)
                    }
            }
        }
    }

    private fun installDownloadedApk(requestId: String) {
        if (updateBusy || firmwareUploadActive) {
            result(requestId, false, "已有更新或固件上传任务正在进行。")
            return
        }
        updateBusy = true
        updateExecutor.execute {
            val outcome = runCatching { onlineUpdates.cachedApk() }
            mainHandler.post {
                updateBusy = false
                if (isDestroyed || isFinishing) return@post
                outcome.onFailure {
                    result(requestId, false, (it as? UpdateFailure)?.message ?: "APK 校验失败，请重新下载。")
                }
                    .onSuccess { file ->
                        if (Build.VERSION.SDK_INT >= 26 && !packageManager.canRequestPackageInstalls()) {
                            val intent = Intent(Settings.ACTION_MANAGE_UNKNOWN_APP_SOURCES,
                                Uri.parse("package:$packageName"))
                            try {
                                startActivity(intent)
                                result(requestId, true, JSONObject().put("permissionRequired", true))
                            } catch (_: ActivityNotFoundException) {
                                result(requestId, false, "系统未提供安装未知应用设置页面。")
                            } catch (_: SecurityException) {
                                result(requestId, false, "此设备的系统策略不允许安装未知应用。")
                            }
                            return@onSuccess
                        }
                        val uri = Uri.Builder().scheme("content").authority("$packageName.updates")
                            .appendPath(file.name).build()
                        val intent = Intent(Intent.ACTION_VIEW).apply {
                            setDataAndType(uri, "application/vnd.android.package-archive")
                            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
                            clipData = ClipData.newUri(contentResolver, "APK 更新", uri)
                        }
                        try {
                            startActivity(intent)
                            result(requestId, true, JSONObject().put("permissionRequired", false))
                        } catch (_: ActivityNotFoundException) {
                            result(requestId, false, "系统 APK 安装器不可用。")
                        } catch (_: SecurityException) {
                            result(requestId, false, "系统拒绝启动 APK 安装。")
                        }
                    }
            }
        }
    }

    private fun loadOutputSetup(deviceId: String?, requestId: String) {
        if (deviceId.isNullOrBlank()) {
            result(requestId, false, "缺少设备 ID，无法读取输出设置。")
            return
        }
        val saved = try { JSONObject(outputSetupPreferences.getString(deviceId, "{}") ?: "{}") }
        catch (_: JSONException) { JSONObject() }
        val outputs = JSONObject()
        for (id in OUTPUT_SETUP_IDS) {
            val fingerprint = saved.opt(id) as? String ?: continue
            outputs.put(id, fingerprint)
        }
        result(requestId, true, JSONObject().put("outputs", outputs))
    }

    private fun saveOutputSetup(deviceId: String?, outputs: JSONObject?, requestId: String) {
        if (deviceId.isNullOrBlank()) {
            result(requestId, false, "缺少设备 ID，无法保存输出设置。")
            return
        }
        if (outputs == null || outputs.keys().asSequence().any { it !in OUTPUT_SETUP_IDS || outputs.opt(it) !is String }) {
            result(requestId, false, "输出设置只接受 fan_a、fan_b、pump 的接线指纹字符串。")
            return
        }
        // 一次保存该设备的整份指纹快照，空对象表示当前没有已设置的接口。
        outputSetupPreferences.edit().putString(deviceId, outputs.toString()).apply()
        result(requestId, true, JSONObject())
    }

    private fun appendAppLog(message: String) {
        synchronized(appLogs) {
            if (appLogs.size == APP_LOG_LIMIT) appLogs.removeFirst()
            appLogs.addLast("${Instant.now()} $message")
        }
        if (::webView.isInitialized) emitEvent("appLogsChanged", JSONObject())
    }

    private fun readThermalHistory(requestId: String, output: String?) {
        val frame = ThermalBridgePayloads.historyRequest(output)
        when {
            frame == null -> result(requestId, false, "请选择风扇 A、风扇 B 或水泵。")
            !ble.supportsThermal() -> result(requestId, false, THERMAL_UNAVAILABLE)
            else -> ble.readJson(UUID_THERMAL_HISTORY, frame) { history, error ->
                if (error != null) result(requestId, false, error)
                else result(requestId, true, history)
            }
        }
    }

    // ———— 运行记录接口（设备热点 HTTP，经原生代理；页面来自 file://，不能直接 fetch） ————

    private fun fetchRecords(requestId: String, payload: JSONObject) {
        val ipv4 = payload.optString("ipv4")
        if (!validIPv4(ipv4)) {
            result(requestId, false, "设备热点地址无效，请重新连接设备并开启热点。")
            return
        }
        runRecordTask(requestId) {
            val connection = openRecordsConnection(ipv4, "/api/v1/records", RECORDS_LIST_TIMEOUT_MS)
            try {
                val code = connection.responseCode
                if (code != HttpURLConnection.HTTP_OK) {
                    throw WifiOtaFailure(recordHttpError(code, connection.getHeaderField("Retry-After"), "记录列表"))
                }
                val body = readRecordBody(connection, RECORDS_LIST_MAX_BYTES)
                try {
                    JSONObject(String(body, StandardCharsets.UTF_8))
                } catch (_: JSONException) {
                    throw WifiOtaFailure("设备返回的记录列表不是有效 JSON。")
                }
            } finally {
                connection.disconnect()
            }
        }
    }

    private fun fetchRecord(requestId: String, payload: JSONObject) {
        val ipv4 = payload.optString("ipv4")
        val id = payload.optLong("id", -1L)
        if (!validIPv4(ipv4)) {
            result(requestId, false, "设备热点地址无效，请重新连接设备并开启热点。")
            return
        }
        if (id < 0 || id > 0xffff_ffffL) {
            result(requestId, false, "记录编号无效。")
            return
        }
        runRecordTask(requestId) {
            val connection = openRecordsConnection(ipv4, "/api/v1/records/$id", RECORD_DOWNLOAD_TIMEOUT_MS)
            try {
                val code = connection.responseCode
                if (code != HttpURLConnection.HTTP_OK) {
                    throw WifiOtaFailure(recordHttpError(code, connection.getHeaderField("Retry-After"), "单条记录"))
                }
                val bytes = readRecordBody(connection, RECORD_MAX_BYTES)
                if (bytes.size < RECORD_HEADER_BYTES) throw WifiOtaFailure("设备返回的记录数据不完整。")
                // 记录最大 8 KiB（32 + 1632 × 5），Base64 后仍在一次 evaluateJavascript 的稳妥范围内；
                // 选 Base64 而不是临时文件：不需要额外的文件生命周期管理与清理，也不会在私有目录留下记录副本。
                JSONObject().put("byteLength", bytes.size)
                    .put("base64", Base64.getEncoder().encodeToString(bytes))
            } finally {
                connection.disconnect()
            }
        }
    }

    private fun runRecordTask(requestId: String, task: () -> JSONObject) {
        if (recordsBusy) {
            result(requestId, false, "已有记录请求正在进行，请稍后重试。")
            return
        }
        recordsBusy = true
        ioExecutor.execute {
            val outcome = runCatching(task)
            mainHandler.post {
                recordsBusy = false
                if (isDestroyed) return@post
                outcome.onSuccess { result(requestId, true, it) }
                    .onFailure { error ->
                        appendAppLog("[记录] 读取失败（${error.javaClass.simpleName}）。")
                        result(requestId, false, recordErrorMessage(error))
                    }
            }
        }
    }

    private fun openRecordsConnection(ipv4: String, path: String, timeoutMs: Int): HttpURLConnection {
        val manager = getSystemService(ConnectivityManager::class.java)
            ?: throw WifiOtaFailure("Android 网络服务不可用。")
        return WifiOtaClient(manager) { appendAppLog("[记录] $it") }.openHotspotGet(ipv4, path, timeoutMs)
    }

    /** 单次读取上限在读取过程里也复查，避免设备未声明 Content-Length 时无限读取。 */
    private fun readRecordBody(connection: HttpURLConnection, limit: Int): ByteArray {
        if (connection.contentLengthLong > limit) throw WifiOtaFailure("设备返回的数据超过单次读取上限。")
        connection.inputStream.use { input ->
            val output = ByteArrayOutputStream()
            val buffer = ByteArray(4096)
            var total = 0
            while (true) {
                val count = input.read(buffer)
                if (count < 0) break
                total += count
                if (total > limit) throw WifiOtaFailure("设备返回的数据超过单次读取上限。")
                output.write(buffer, 0, count)
            }
            return output.toByteArray()
        }
    }

    private fun recordHttpError(code: Int, retryAfterHeader: String?, target: String): String = when (code) {
        // 详情 404 = 记录在列表读取之后被新记录覆盖；列表 404 通常意味着固件还没有该接口。
        404 -> if (target == "记录列表") "设备没有运行记录接口（HTTP 404），请升级固件。" else "该记录已被新记录覆盖。"
        405 -> "设备固件不支持记录接口（HTTP 405），请升级固件。"
        503 -> {
            // OTA 进行中固件回 503；遵守 Retry-After，让用户知道大概多久后能再试。
            val seconds = retryAfterHeader?.trim()?.toLongOrNull()?.coerceIn(1L, 3600L)
            if (seconds == null) "设备正在升级固件，记录接口暂不可用，请稍后重试。"
            else "设备正在升级固件，记录接口暂不可用，请约 $seconds 秒后重试。"
        }
        else -> "设备返回意外的记录应答（HTTP $code）。"
    }

    private fun recordErrorMessage(error: Throwable): String = when (error) {
        is WifiOtaFailure -> error.message ?: "读取设备记录失败。"
        is SocketTimeoutException -> "读取设备记录超时，请确认手机已连接到设备热点后重试。"
        is SecurityException -> "读取设备记录受 Android 网络权限限制，请检查应用是否可以访问本地网络。"
        is IOException -> "连接设备热点失败，请确认已在手机 Wi-Fi 设置中连接设备热点后重试。"
        else -> "读取设备记录失败，请查看应用日志。"
    }

    private fun writeThermalCommand(requestId: String, uuid: UUID, command: JSONObject?, invalidMessage: String) {
        when {
            command == null -> result(requestId, false, invalidMessage)
            !ble.supportsThermal() -> result(requestId, false, THERMAL_UNAVAILABLE)
            firmwareUploadActive -> result(requestId, false, "固件升级中，暂不能写入曲线或临时控制风扇。")
            else -> ble.writeJson(uuid, command) { error ->
                if (error == null) result(requestId, true, JSONObject())
                else result(requestId, false, error)
            }
        }
    }

    private fun loadThermalSchemes(requestId: String, deviceId: String?) {
        runThermalSchemeTask(requestId, deviceId) { key ->
            val saved = thermalSchemePreferences.getString(key, "[]") ?: "[]"
            require(saved.length <= ThermalBridgePayloads.SCHEMES_MAX_BYTES)
            val schemes = JSONArray(saved)
            require(ThermalBridgePayloads.encodeSchemes(schemes) != null)
            JSONObject().put("schemes", schemes)
        }
    }

    private fun saveThermalSchemes(requestId: String, deviceId: String?, schemes: JSONArray?) {
        val encoded = ThermalBridgePayloads.encodeSchemes(schemes)
        if (encoded == null) {
            result(requestId, false, "最多保存 8 套有效的曲线方案，名称不能留空或超过 ${ThermalBridgePayloads.SCHEME_NAME_MAX_CHARS} 字符。")
            return
        }
        runThermalSchemeTask(requestId, deviceId) { key ->
            check(thermalSchemePreferences.edit().putString(key, encoded).commit())
            JSONObject()
        }
    }

    private fun runThermalSchemeTask(requestId: String, deviceId: String?, task: (String) -> JSONObject) {
        if (deviceId == null || deviceId != ble.connectedDeviceId()) {
            result(requestId, false, "本地方案只能用于当前已连接的设备。")
            return
        }
        val page = webPage
        // 串行读写，保存结果在真正写入手机后才返回。切换设备后不把旧方案交给新设备页面。
        thermalSchemeExecutor.execute {
            val outcome = runCatching { task(deviceId) }
            mainHandler.post {
                if (isDestroyed || page !== webPage) return@post
                if (deviceId != ble.connectedDeviceId()) result(requestId, false, "设备连接已变化，请重试。")
                else outcome.onSuccess { result(requestId, true, it) }
                    .onFailure { result(requestId, false, "无法读取或保存本地温控方案。") }
            }
        }
    }

    // 通用剪贴板写入（设置页复制热点凭据）。WebView 在 file:// 或不安全上下文里
    // navigator.clipboard 常不可用，所以复制以这里为主路径，网页侧仅在原生不可用时回退。
    private fun copyToClipboard(requestId: String, text: String?) {
        val value = text?.takeIf { it.isNotBlank() }
        if (value == null) {
            result(requestId, false, "没有可复制的内容。")
            return
        }
        if (value.length > CLIPBOARD_MAX_CHARS) {
            result(requestId, false, "内容过长，无法复制。")
            return
        }
        try {
            val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            clipboard.setPrimaryClip(ClipData.newPlainText("温控器", value))
            result(requestId, true, JSONObject())
        } catch (_: Exception) {
            result(requestId, false, "无法写入剪贴板，请长按选择文本手动复制。")
        }
    }

    private fun copyThermalJson(requestId: String, value: Any?) {
        val text = ThermalBridgePayloads.exportText(value)
        if (text == null) {
            result(requestId, false, THERMAL_EXPORT_INVALID)
            return
        }
        try {
            val clipboard = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            clipboard.setPrimaryClip(ClipData.newPlainText("温控 JSON", text))
            result(requestId, true, JSONObject())
        } catch (_: Exception) {
            result(requestId, false, "无法复制温控 JSON，请尝试保存文件。")
        }
    }

    private fun saveThermalJson(requestId: String, value: Any?) {
        val text = ThermalBridgePayloads.exportText(value)
        if (text == null) result(requestId, false, THERMAL_EXPORT_INVALID)
        else exportDocument(DocumentExport(requestId, text, label = "温控 JSON"),
            "application/json", "thermo-control-thermal-${Instant.now().epochSecond}.json")
    }

    private fun exportAppLogs(requestId: String, text: String?) {
        if (text.isNullOrBlank() || text.length > APP_LOG_EXPORT_MAX_CHARS) {
            result(requestId, false, "没有可导出的日志，或日志内容过长。")
            return
        }
        exportDocument(DocumentExport(requestId, text, label = "日志"),
            "text/plain", "thermo-control-${Instant.now().epochSecond}.txt")
    }

    private fun exportDocument(export: DocumentExport, mimeType: String, fileName: String) {
        if (pendingDocumentExport != null || fileChooserCallback != null) {
            result(export.requestId, false, "已有文件选择或保存任务正在进行。")
            return
        }
        val intent = Intent(Intent.ACTION_CREATE_DOCUMENT).apply {
            addCategory(Intent.CATEGORY_OPENABLE)
            type = mimeType
            putExtra(Intent.EXTRA_TITLE, fileName)
        }
        pendingDocumentExport = export
        try {
            @Suppress("DEPRECATION")
            startActivityForResult(intent, REQUEST_DOCUMENT_EXPORT)
        } catch (_: ActivityNotFoundException) {
            pendingDocumentExport = null
            result(export.requestId, false, "系统文件保存界面不可用。")
        } catch (_: SecurityException) {
            pendingDocumentExport = null
            result(export.requestId, false, "系统拒绝打开文件保存界面。")
        }
    }

    private fun completeDocumentExport(resultCode: Int, uri: Uri?) {
        val export = pendingDocumentExport ?: return
        if (resultCode != RESULT_OK || uri?.scheme != "content") {
            pendingDocumentExport = null
            if (resultCode == RESULT_CANCELED) result(export.requestId, true, JSONObject().put("cancelled", true))
            else result(export.requestId, false, "系统未返回可保存${export.label}的位置。")
            return
        }
        ioExecutor.execute {
            val errorMessage = try {
                val stream = contentResolver.openOutputStream(uri, "wt") ?: throw IOException()
                stream.use { it.write(export.text.toByteArray(StandardCharsets.UTF_8)) }
                null
            } catch (error: Exception) {
                appendAppLog("${export.label}导出失败（${error.javaClass.simpleName}）。")
                "${export.label}保存失败，请选择其他保存位置。"
            }
            mainHandler.post {
                pendingDocumentExport = null
                if (errorMessage == null) result(export.requestId, true, JSONObject().put("cancelled", false))
                else result(export.requestId, false, errorMessage)
            }
        }
    }

    private fun authorizeOta(requestId: String) {
        if (firmwareUploadActive) {
            appendAppLog("[Wi-Fi OTA] 已有上传任务，本次授权申请未发送。")
            result(requestId, false, "已有固件升级正在进行。")
            return
        }
        val endpoint = ble.wifiOtaEndpoint()
        if (endpoint == null) {
            appendAppLog("[Wi-Fi OTA] 授权前未取得已配对设备的可用热点状态。")
            result(requestId, false, "请先连接蓝牙并开启设备热点，再申请 Wi-Fi OTA 授权。")
            return
        }
        val previousToken = ble.currentOtaToken()
        appendAppLog("[Wi-Fi OTA] 通过蓝牙申请上传授权。")
        val command = JSONObject().put("schemaVersion", 1).put("op", "ota.authorize")
        ble.writeJson(UUID_CONTROL, command) { writeError ->
            if (writeError != null) {
                appendAppLog("[Wi-Fi OTA] GATT 授权命令写入失败。")
                result(requestId, false, writeError)
                return@writeJson
            }
            appendAppLog("[Wi-Fi OTA] GATT 已确认授权命令，正在回读状态。")
            // 主动读取授权后的 STATUS，避免使用上次轮询留下的令牌和热点状态。
            ble.readJson(UUID_STATUS) { status, readError ->
                if (readError != null || status == null) {
                    appendAppLog("[Wi-Fi OTA] GATT 授权命令已确认，状态回读失败。")
                    result(requestId, false, readError ?: "读取设备 OTA 授权状态失败。")
                    return@readJson
                }
                ble.publishStatus(status)
                val token = ble.currentOtaToken()
                if (ble.wifiOtaEndpoint() != endpoint || !validOtaToken(token) || token == previousToken) {
                    appendAppLog("[Wi-Fi OTA] 状态回读未确认当前热点的新授权。")
                    result(requestId, false, "设备未确认本次热点 OTA 授权，请检查热点与蓝牙连接。")
                    return@readJson
                }
                appendAppLog("[Wi-Fi OTA] 已确认新授权。")
                result(requestId, true, JSONObject())
            }
        }
    }

    /**
     * 停止正在进行的固件传输（Wi-Fi 热点上传与蓝牙直传共用这一个动作）。
     *
     * 幂等且线程安全：整个方法在主线程（dispatch）执行，只写 [uploadCancelRequested] 这类 @Volatile 标志，
     * 上传线程只读这些标志；重复点击沿用同一结果，不会重复触碰连接。
     *
     * 刷写阶段保护：字节一旦全部发完（[uploadFlushPhase]），设备已在校验并切换启动分区，
     * 此时中止会打断切槽，必须拒绝，且不得断开连接或打断上传循环。
     */
    private fun cancelUpload(requestId: String) {
        if (!firmwareUploadActive) {
            result(requestId, false, "当前没有进行中的传输。")
            return
        }
        if (uploadFlushPhase) {
            appendAppLog("[OTA] 已进入刷写阶段，拒绝中止请求。")
            result(requestId, false, "设备正在刷写，不能中断。")
            return
        }
        if (uploadCancelRequested) {
            result(requestId, true, JSONObject().put("cancelled", true).put("message", "已请求停止传输。"))
            return
        }
        uploadCancelRequested = true
        appendAppLog("[OTA] 收到中止请求，正在停止传输。")
        // Wi-Fi：先关掉上传 socket，让阻塞中的写循环立即退出；循环本身也会在每片前检查中止标志。
        // 客户端断开即中止，固件侧据此丢弃半写入槽。
        wifiUpload?.abort()
        // 蓝牙：停发剩余分片，并由 BleOtaTransfer 按 protocol/README.md 回 `0x04` 中止帧。
        // 说明：当前 Android 壳的 dispatch 里没有 BLE 固件直传入口（BleOtaTransfer 尚未接线），
        // 因此这一分支暂不可达，仅保留协议完整性；接入时需要把实例写进 bleUpload。
        bleUpload?.cancel()
        result(requestId, true, JSONObject().put("cancelled", true).put("message", "已请求停止传输，可重新发起升级。"))
    }

    private fun uploadFirmware(payload: JSONObject, requestId: String, online: Boolean) {
        if (firmwareUploadActive) {
            result(requestId, false, "已有固件升级正在进行。")
            return
        }
        val ipv4 = payload.optString("ipv4")
        val token = payload.optString("token")
        val endpoint = ble.wifiOtaEndpoint()
        if (endpoint?.ipv4 != ipv4 || !validOtaToken(token) || ble.currentOtaToken() != token) {
            appendAppLog("[Wi-Fi OTA] 上传请求与当前设备热点或授权状态不符。")
            result(requestId, false, "设备热点或 OTA 授权已变化，请重新授权。")
            return
        }
        if (online && payload.optString("pageId") != webPage.id) {
            result(requestId, false, "页面已刷新，请重试。")
            return
        }
        val firmware = ble.currentFirmwareVersion()
        val encoded = if (online) null else {
            val fileName = payload.opt("fileName") as? String
            if (fileName?.endsWith(".bin", ignoreCase = true) != true) {
                result(requestId, false, "请选择 .bin 固件镜像。")
                return
            }
            val base64 = payload.opt("base64") as? String
            if (base64.isNullOrEmpty() || base64.length > OTA_BASE64_MAX_CHARS) {
                result(requestId, false, OTA_IMAGE_LENGTH_ERROR)
                return
            }
            base64
        }
        if (online && (firmware == null || updateBusy || payload.optInt("revision", -1) != 0)) {
            result(requestId, false, "请先读取当前设备固件版本，并等待下载完成。")
            return
        }
        val password = ble.currentHotspotPassword()
        firmwareUploadActive = true
        // 新会话从头开始：清掉上一次的中止与刷写阶段标志。
        uploadCancelRequested = false
        uploadFlushPhase = false
        ioExecutor.execute {
            try {
                val image = if (online) {
                    onlineUpdates.firmwareImage(payload.optString("version"), 0, requireNotNull(firmware))
                } else {
                    try { Base64.getDecoder().decode(requireNotNull(encoded)) }
                    catch (_: IllegalArgumentException) { throw WifiOtaFailure("固件的 Base64 编码无效。") }
                }
                if (image.size !in 1..OTA_IMAGE_MAX_BYTES) throw WifiOtaFailure(OTA_IMAGE_LENGTH_ERROR)
                if (image[0] != 0xE9.toByte()) throw WifiOtaFailure("请选择 ESP32-C3 的 OTA 应用镜像 .bin 文件。")
                appendAppLog("[Wi-Fi OTA] 固件已载入，正在查找设备热点网络。")
                val manager = getSystemService(ConnectivityManager::class.java)
                    ?: throw WifiOtaFailure("Android 网络服务不可用。")
                val uploader = WifiOtaClient(manager) { appendAppLog("[Wi-Fi OTA] $it") }
                wifiUpload = uploader
                uploader.upload(ipv4, token, password, image, checkTarget = {
                    // 中止请求在建立连接前也要尽快生效。
                    if (uploadCancelRequested) throw WifiOtaFailure("固件传输已取消。")
                    if (ble.wifiOtaEndpoint() != endpoint || ble.currentOtaToken() != token) {
                        throw WifiOtaFailure("蓝牙授权或设备热点已变化，请重新连接并授权。")
                    }
                }, shouldCancel = { uploadCancelRequested }, transferComplete = { uploadFlushPhase = true }) { sent ->
                    emitEvent("otaProgress", JSONObject().put("state", "uploading")
                        .put("progressPercent", sent * 100.0 / image.size))
                }
                emitEvent("otaProgress", JSONObject().put("state", "uploaded").put("progressPercent", 100))
                finishFirmwareUpload(requestId, true, JSONObject().put("message", "设备已校验并写入固件，即将重启。请重新连接核对版本。"))
            } catch (error: UpdateFailure) {
                finishFirmwareUpload(requestId, false, cancelledMessage() ?: error.message ?: "在线固件校验失败，请重新下载。")
            } catch (error: WifiOtaFailure) {
                finishFirmwareUpload(requestId, false, cancelledMessage() ?: error.message ?: "热点 OTA 失败，请查看应用日志。")
            } catch (error: Exception) {
                if (error is InterruptedException) Thread.currentThread().interrupt()
                appendAppLog("[Wi-Fi OTA] 上传任务中断（${error.javaClass.simpleName}）。")
                finishFirmwareUpload(requestId, false, cancelledMessage() ?: "热点 OTA 任务中断，请查看应用日志。")
            }
        }
    }

    /**
     * 中止请求优先于底层异常文本：socket 被主动断开与写循环主动退出都会走到这里，
     * 统一让上传回执以"已取消"错误返回，而不是模糊的连接中断。
     */
    private fun cancelledMessage(): String? =
        if (uploadCancelRequested) "固件传输已取消。" else null

    private fun finishFirmwareUpload(requestId: String, ok: Boolean, response: Any) {
        mainHandler.post {
            firmwareUploadActive = false
            // 会话结束（含被中止）：清掉标志并释放上传器，下一次上传从头开始。
            uploadCancelRequested = false
            uploadFlushPhase = false
            wifiUpload = null
            result(requestId, ok, response)
        }
    }

    private fun validOtaToken(token: String?): Boolean = token != null && token.length == 32 &&
        token.all { it in '0'..'9' || it in 'a'..'f' }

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

    private data class DocumentExport(val requestId: String, val text: String, val label: String)

    private data class WifiOtaEndpoint(val connection: BluetoothGatt, val ipv4: String)

    private fun result(id: String, ok: Boolean, value: Any?) {
        val valueJson = when (value) {
            null -> "null"
            is JSONObject, is JSONArray -> value.toString()
            else -> JSONObject.quote(value.toString())
        }
        val script = "window.thermoNativeResult(${JSONObject.quote(id)},$ok,$valueJson)"
        mainHandler.post { if (!isDestroyed && ::webView.isInitialized) webView.evaluateJavascript(script, null) }
    }

    private fun emitEvent(name: String, payload: JSONObject) {
        val script = "window.thermoNativeEvent(${JSONObject.quote(name)},${payload})"
        mainHandler.post { if (!isDestroyed && ::webView.isInitialized) webView.evaluateJavascript(script, null) }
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

        private val bondTimeout = Runnable {
            val device = pendingBondDevice ?: return@Runnable
            try {
                // 广播遗漏或迟到时，以系统实际配对状态为准，不让本次请求无限挂起。
                if (device.bondState == BluetoothDevice.BOND_BONDED) openGatt(device)
                else failConnect("蓝牙配对超时，请确认手机上的配对提示后重试。")
            } catch (_: SecurityException) { failConnect("蓝牙连接权限未授予。") }
        }
        private val gattConnectTimeout = Runnable {
            if (connectCallback != null) {
                val stage = if (chars.isEmpty()) "蓝牙连接或服务发现" else "读取加密配置快照"
                failConnect("${stage}超时，请重新连接。")
            }
        }

        fun wifiOtaEndpoint(): WifiOtaEndpoint? {
            val connection = gatt ?: return null
            val wifi = latestStatus?.optJSONObject("wifi") ?: return null
            if (wifi.opt("enabled") != true || wifi.opt("apActive") != true ||
                (!wifi.isNull("error") && wifi.optString("error").isNotEmpty())) return null
            val ipv4 = wifi.optString("apIpv4")
            if (!validIPv4(ipv4) || gatt !== connection || !isBonded(connection)) return null
            return WifiOtaEndpoint(connection, ipv4)
        }

        fun connectedDeviceId(): String? {
            val connection = gatt ?: return null
            return if (connectCallback == null && isBonded(connection)) connection.device.address else null
        }

        fun supportsThermal(): Boolean = connectedDeviceId() != null && chars.containsKey(UUID_THERMAL_HISTORY)

        fun currentFirmwareVersion(): String? = latestStatus?.opt("firmwareVersion") as? String

        fun currentOtaToken(): String? = latestStatus?.optJSONObject("ota")?.opt("uploadToken") as? String

        fun currentHotspotPassword(): String? = latestStatus?.optJSONObject("wifi")?.opt("password") as? String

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
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S ||
                checkSelfPermission(Manifest.permission.BLUETOOTH_SCAN) == PackageManager.PERMISSION_GRANTED) {
                try { scannerCallback?.let { adapter?.bluetoothLeScanner?.stopScan(it) } } catch (_: Exception) { }
            }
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
                val state = device.bondState
                if (state == BluetoothDevice.BOND_BONDED) {
                    openGatt(device)
                } else {
                    pendingBondDevice = device
                    mainHandler.postDelayed(bondTimeout, BOND_TIMEOUT_MS)
                    if (state != BluetoothDevice.BOND_BONDING && !device.createBond()) {
                        failConnect("无法启动系统蓝牙配对，请重试。")
                    }
                }
            } catch (_: SecurityException) { failConnect("蓝牙连接权限未授予。") }
        }

        fun onBondStateChanged(device: BluetoothDevice, bondState: Int) {
            val target = pendingBondDevice?.takeIf { it.address == device.address } ?: return
            try {
                // 只推进当前目标，并核对系统实际状态，忽略已经过时的广播。
                if (target.bondState != bondState) return
                when (bondState) {
                    BluetoothDevice.BOND_BONDED -> openGatt(target)
                    BluetoothDevice.BOND_NONE -> failConnect("蓝牙配对未完成，GATT 操作已取消。")
                }
            } catch (_: SecurityException) { failConnect("蓝牙连接权限未授予。") }
        }

        private fun takePendingConnect(): ((String?) -> Unit)? {
            mainHandler.removeCallbacks(bondTimeout)
            pendingBondDevice = null
            return pendingConnect.also { pendingConnect = null }
        }

        private fun openGatt(device: BluetoothDevice) {
            try {
                if (device.bondState != BluetoothDevice.BOND_BONDED) { failConnect("设备尚未完成配对，已阻止 GATT 操作。"); return }
                closeGatt("蓝牙连接已切换。")
                connectCallback = takePendingConnect()
                gatt = device.connectGatt(this@MainActivity, false, gattCallback, BluetoothDevice.TRANSPORT_LE)
                if (gatt == null) failConnect("无法建立蓝牙连接。")
                else mainHandler.postDelayed(gattConnectTimeout, GATT_CONNECT_TIMEOUT_MS)
            } catch (_: SecurityException) { failConnect("蓝牙连接权限未授予。") }
        }

        private fun failConnect(message: String) {
            val bondCallback = takePendingConnect()
            closeGatt(message)
            bondCallback?.invoke(message)
            // 连接失败必须留下可见原因：只发 disconnected 会把界面复位成"未连接"而不显示任何提示。
            android.util.Log.w("ThermoBle", "connect failed: $message")
            appendAppLog("[蓝牙] $message")
            emitEvent("error", JSONObject().put("message", message))
        }

        private fun onCurrentGatt(callbackGatt: BluetoothGatt, action: () -> Unit) {
            // 所有 GATT 回调、超时和事务状态都在主线程处理。
            mainHandler.post { if (gatt === callbackGatt) action() }
        }

        private fun discoverServices(connection: BluetoothGatt) {
            val started = try { connection.discoverServices() } catch (_: SecurityException) { false }
            if (!started) failConnect("无法启动 GATT 服务发现。")
        }

        private val gattCallback = object : BluetoothGattCallback() {
            override fun onConnectionStateChange(callbackGatt: BluetoothGatt, status: Int, newState: Int) {
                onCurrentGatt(callbackGatt) {
                    if (status != BluetoothGatt.GATT_SUCCESS || newState == BluetoothProfile.STATE_DISCONNECTED) {
                        val reason = "蓝牙连接中断（GATT 状态 $status，新状态 $newState），请重新连接。"
                        closeGatt(reason, requestDisconnect = false)
                        emitEvent("disconnected", JSONObject())
                        // 断开原因同样要可见，否则用户只看到界面变回"未连接"。
                        android.util.Log.w("ThermoBle", reason)
                        appendAppLog("[蓝牙] $reason")
                        emitEvent("error", JSONObject().put("message", reason))
                    } else if (newState == BluetoothProfile.STATE_CONNECTED) {
                        if (!isBonded(callbackGatt)) {
                            failConnect("GATT 未配对，已阻止后续操作。")
                            return@onCurrentGatt
                        }
                        // 分帧特征每片至多 20 字节，默认 ATT MTU 即可。
                        discoverServices(callbackGatt)
                    }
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
                    val error = when {
                        !isBonded(callbackGatt) -> "蓝牙配对已失效。"
                        status == BluetoothGatt.GATT_SUCCESS -> null
                        else -> "设备未确认 GATT 写入（状态 $status），请检查配对或设备状态。"
                    }
                    takeGattOperation()?.complete?.invoke(null, error)
                }
            }
        }

        private fun completeServiceDiscovery(callbackGatt: BluetoothGatt, status: Int) {
            if (status != BluetoothGatt.GATT_SUCCESS || !isBonded(callbackGatt)) {
                failConnect("服务发现失败或蓝牙配对已失效。"); return
            }
            val service = callbackGatt.getService(UUID_SERVICE) ?: run { failConnect("未找到温控器协议服务。"); return }
            val found = listOf(UUID_CONFIG, UUID_STATUS, UUID_CONTROL).mapNotNull { uuid ->
                service.getCharacteristic(uuid)?.let { uuid to it }
            }.toMap()
            if (found.size != 3) { failConnect("温控器 GATT 特征不完整。"); return }
            val requiredProperties = BluetoothGattCharacteristic.PROPERTY_READ or BluetoothGattCharacteristic.PROPERTY_WRITE
            if ((found[UUID_CONFIG]!!.properties and requiredProperties) != requiredProperties ||
                (found[UUID_STATUS]!!.properties and requiredProperties) != requiredProperties ||
                (found[UUID_CONTROL]!!.properties and BluetoothGattCharacteristic.PROPERTY_WRITE) == 0) {
                failConnect("CONFIG/STATUS 必须可读可写，CONTROL 必须可写。"); return
            }
            val history = service.getCharacteristic(UUID_THERMAL_HISTORY)
            // 新特征可选；旧固件仍沿用原来的配对与读取流程。加密权限由固件在 GATT 层强制。
            chars = if (history != null && (history.properties and requiredProperties) == requiredProperties)
                found + (UUID_THERMAL_HISTORY to history) else found
            readJson(UUID_CONFIG) { config, error ->
                if (callbackGatt !== gatt) return@readJson
                if (error != null || config?.optInt("schemaVersion") != 1) {
                    failConnect(error ?: "配置快照格式无效。"); return@readJson
                }
                mainHandler.removeCallbacks(gattConnectTimeout)
                val completion = connectCallback
                connectCallback = null
                completion?.invoke(null)
                val name = try { callbackGatt.device.name } catch (_: SecurityException) { null }
                emitEvent("connected", JSONObject().put("id", callbackGatt.device.address)
                    .put("name", name ?: "温控器"))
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

        fun readJson(
            uuid: UUID,
            requestFrame: ByteArray = byteArrayOf(0x03),
            completion: (JSONObject?, String?) -> Unit
        ) {
            enqueueTransaction {
                if (!ready(uuid)) { completion(null, "\u8bf7\u5148\u914d\u5bf9\u5e76\u8fde\u63a5\u8bbe\u5907\u3002"); finishTransaction(); return@enqueueTransaction }
                val resultBytes = ByteArrayOutputStream()
                rawWrite(uuid, requestFrame) { writeError ->
                    if (writeError != null) { completion(null, writeError); finishTransaction(); return@rawWrite }
                    fun readNext() {
                        rawRead(uuid) { frame, readError ->
                            if (readError != null || frame == null) { completion(null, readError ?: "GATT \u8bfb\u53d6\u5931\u8d25\u3002"); finishTransaction(); return@rawRead }
                            if (frame.size !in 2..20 || (frame[0] != 0x04.toByte() && frame[0] != 0x05.toByte())) {
                                // 把实际长度和首字节带上：空值 = 固件没应答（曾因 accept_unprocessed
                                // 越界 panic 而停机），长度/首字节异常 = 协议不匹配。
                                val detail = if (frame.isEmpty()) "\u7a7a\u503c"
                                else "\u957f\u5ea6 ${frame.size}\uff0c\u9996\u5b57\u8282 0x%02X".format(frame[0])
                                completion(null, "\u8bbe\u5907\u8fd4\u56de\u7684\u5206\u7247\u5e27\u65e0\u6548\uff08$detail\uff09\u3002"); finishTransaction(); return@rawRead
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
            UUID_CONFIG -> ThermalBridgePayloads.CONFIG_MAX_BYTES
            UUID_CONTROL -> 256
            UUID_STATUS -> 1024
            UUID_THERMAL_HISTORY -> ThermalBridgePayloads.HISTORY_MAX_BYTES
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
                if (connectCallback != null) {
                    failConnect("读取加密配置快照超时，请重新连接。")
                } else {
                    val message = "GATT 操作超时，蓝牙已断开，请重新连接后重试。"
                    appendAppLog("[蓝牙] $message")
                    closeGatt(message)
                    emitEvent("disconnected", JSONObject())
                    // 后台状态轮询会忽略单次请求失败，但链路已断开时必须显示原因。
                    emitEvent("error", JSONObject().put("message", message))
                }
            }
            activeOperation = operation
            val started = try { start(connection, characteristic) } catch (_: Exception) { false }
            if (started) mainHandler.postDelayed(operation.timeout, GATT_OPERATION_TIMEOUT_MS)
            else takeGattOperation()?.complete?.invoke(null, startError)
        }

        @Suppress("DEPRECATION") // Android 12 及以下必须使用旧写入 API。
        private fun rawWrite(uuid: UUID, bytes: ByteArray, completion: (String?) -> Unit) {
            if (bytes.size !in 1..20) { completion("GATT 分片长度必须为 1–20 字节。"); return }
            startGattOperation(uuid, false, "无法开始 GATT 写入。", { _, error -> completion(error) }) { connection, characteristic ->
                val writeType = BluetoothGattCharacteristic.WRITE_TYPE_DEFAULT
                try {
                    if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                        connection.writeCharacteristic(characteristic, bytes, writeType) == BluetoothStatusCodes.SUCCESS
                    } else {
                        characteristic.writeType = writeType
                        characteristic.value = bytes
                        connection.writeCharacteristic(characteristic)
                    }
                } catch (_: SecurityException) { false }
            }
        }

        private fun rawRead(uuid: UUID, completion: (ByteArray?, String?) -> Unit) {
            startGattOperation(uuid, true, "无法读取设备快照。", completion) { connection, characteristic ->
                try { connection.readCharacteristic(characteristic) } catch (_: SecurityException) { false }
            }
        }

        private fun closeGatt(message: String, requestDisconnect: Boolean = true) {
            val old = gatt
            gatt = null
            mainHandler.removeCallbacks(gattConnectTimeout)
            chars = emptyMap()
            latestStatus = null
            val operation = takeGattOperation()
            val completion = connectCallback
            connectCallback = null
            if (Build.VERSION.SDK_INT < Build.VERSION_CODES.S ||
                checkSelfPermission(Manifest.permission.BLUETOOTH_CONNECT) == PackageManager.PERMISSION_GRANTED) {
                if (requestDisconnect) try { old?.disconnect() } catch (_: Exception) { }
                try { old?.close() } catch (_: Exception) { }
            }
            completion?.invoke(message)
            // 事务收到错误后会收尾；队列中的请求因连接已清除而逐个失败返回。
            operation?.complete?.invoke(null, message)
        }

        fun disconnect() {
            stopScan()
            val bondCallback = takePendingConnect()
            closeGatt("蓝牙已断开。")
            bondCallback?.invoke("蓝牙配对已取消。")
            emitEvent("disconnected", JSONObject())
        }

        fun close() = disconnect()
    }

    companion object {
        private const val WEB_HOST = "thermo-control.invalid"
        private const val WEB_ORIGIN = "https://$WEB_HOST"
        private const val WEB_READY_TIMEOUT_MS = 15_000L
        private val WEB_HEADERS = mapOf(
            "Cache-Control" to "no-store",
            "X-Content-Type-Options" to "nosniff",
            "Content-Security-Policy" to "default-src 'none'; script-src 'self'; style-src 'self' 'unsafe-inline'; " +
                "img-src 'self' data:; frame-src 'none'; object-src 'none'; base-uri 'none'; form-action 'none'"
        )
        private val WEB_RESOURCES = mapOf(
            "index.html" to "text/html", "app.js" to "text/javascript", "styles.css" to "text/css",
            "thermal-tools.js" to "text/javascript",
            "curve-editor.js" to "text/javascript", "curve-editor.css" to "text/css", "pcb-scene.js" to "text/javascript",
            "icon.svg" to "image/svg+xml", "pcb-fallback.svg" to "image/svg+xml", "vendor/thermo-three.min.js" to "text/javascript"
        )
        private const val BOND_TIMEOUT_MS = 60_000L
        private const val GATT_CONNECT_TIMEOUT_MS = 45_000L
        private const val GATT_OPERATION_TIMEOUT_MS = 10_000L
        private const val OTA_IMAGE_MAX_BYTES = 1_966_080
        private const val OTA_BASE64_MAX_CHARS = ((OTA_IMAGE_MAX_BYTES + 2) / 3) * 4
        private const val OTA_IMAGE_LENGTH_ERROR = "固件大小需大于 0 且不超过 1,966,080 字节。"
        // 记录接口：列表轻量（15 s），单条含二进制（30 s）；两者都限制单次读取字节数。
        private const val RECORDS_LIST_TIMEOUT_MS = 15_000
        private const val RECORD_DOWNLOAD_TIMEOUT_MS = 30_000
        private const val RECORDS_LIST_MAX_BYTES = 65_536
        private const val RECORD_HEADER_BYTES = 32
        // 记录采样点 5 字节（temp i8 + rpmA u16 + rpmB u16），容量 1632 点 → 32 + 1632 × 5 = 8192 字节，再留 1 KiB 余量。
        private const val RECORD_MAX_SAMPLES = 1632
        private const val RECORD_MAX_BYTES = RECORD_HEADER_BYTES + RECORD_MAX_SAMPLES * 5 + 1024
        private const val REQUEST_BLUETOOTH = 7401
        private const val REQUEST_FILE_PICKER = 7402
        private const val REQUEST_DOCUMENT_EXPORT = 7403
        private const val REQUEST_WIFI_PERMISSIONS = 7404
        // 热点凭据之类的短文本；超长内容直接拒绝，避免把大文本塞进系统剪贴板。
        private const val CLIPBOARD_MAX_CHARS = 4096
        private const val THERMAL_UNAVAILABLE = "请连接支持温控工具的设备；旧固件需要先升级。"
        private const val THERMAL_EXPORT_INVALID = "没有可导出的温控 JSON，或内容超过 64 KiB。"
        private const val APP_LOG_LIMIT = 128
        private const val APP_LOG_EXPORT_MAX_CHARS = 256_000
        private val OUTPUT_SETUP_IDS = setOf("fan_a", "fan_b", "pump")
        /** 与 web/styles.css 的 --bg 一致，用于窗口与 WebView 底色，避免加载期闪白。 */
        private val WINDOW_BACKGROUND = Color.rgb(11, 16, 20)
        private val UUID_SERVICE = UUID.fromString("a34f0000-7b8c-4d1a-9e22-6f83e0d10000")
        private val UUID_CONFIG = UUID.fromString("a34f0001-7b8c-4d1a-9e22-6f83e0d10000")
        private val UUID_STATUS = UUID.fromString("a34f0003-7b8c-4d1a-9e22-6f83e0d10000")
        private val UUID_CONTROL = UUID.fromString("a34f0004-7b8c-4d1a-9e22-6f83e0d10000")
        private val UUID_THERMAL_HISTORY = UUID.fromString("a34f0006-7b8c-4d1a-9e22-6f83e0d10000")

    }
}
