import CoreBluetooth
import Foundation
import Network
import UIKit
import WebKit
import Darwin

private final class WeakScriptMessageHandler: NSObject, WKScriptMessageHandler {
    weak var delegate: WKScriptMessageHandler?

    init(_ delegate: WKScriptMessageHandler) {
        self.delegate = delegate
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        delegate?.userContentController(userContentController, didReceive: message)
    }
}
private final class NoRedirectDelegate: NSObject, URLSessionTaskDelegate {
    func urlSession(_ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse, newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void) {
        completionHandler(nil)
    }
}

private enum ProtocolUUID {
    static let service = CBUUID(string: "a34f0000-7b8c-4d1a-9e22-6f83e0d10000")
    static let config = CBUUID(string: "a34f0001-7b8c-4d1a-9e22-6f83e0d10000")
    static let wifi = CBUUID(string: "a34f0002-7b8c-4d1a-9e22-6f83e0d10000")
    static let status = CBUUID(string: "a34f0003-7b8c-4d1a-9e22-6f83e0d10000")
    static let control = CBUUID(string: "a34f0004-7b8c-4d1a-9e22-6f83e0d10000")
}

final class MainViewController: UIViewController, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
    private var webView: WKWebView!
    private var ble: BLEController!
    private let bridgeName = "thermo"
    private var webRootURL: URL?
    private var activeOTASession: URLSession?

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = UIColor(red: CGFloat(11)/255, green: CGFloat(16)/255, blue: CGFloat(20)/255, alpha: 1)
        let content = WKUserContentController()
        content.add(WeakScriptMessageHandler(self), name: bridgeName)
        let configuration = WKWebViewConfiguration()
        configuration.userContentController = content
        configuration.websiteDataStore = .nonPersistent()
        configuration.preferences.javaScriptCanOpenWindowsAutomatically = false
        webView = WKWebView(frame: .zero, configuration: configuration)
        webView.navigationDelegate = self
        webView.uiDelegate = self
        webView.scrollView.contentInsetAdjustmentBehavior = .never
        webView.isOpaque = false
        webView.backgroundColor = view.backgroundColor
        webView.scrollView.backgroundColor = view.backgroundColor
        webView.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(webView)
        NSLayoutConstraint.activate([
            webView.leadingAnchor.constraint(equalTo: view.leadingAnchor),
            webView.trailingAnchor.constraint(equalTo: view.trailingAnchor),
            // 顶部不缩进到安全区：由页面用 env(safe-area-inset-top) 自己让开状态栏，
            // 状态栏区域显示页面自身的深色渐变，而不是一块与页面断开固定底色。
            webView.topAnchor.constraint(equalTo: view.topAnchor),
            webView.bottomAnchor.constraint(equalTo: view.bottomAnchor)
        ])

        ble = BLEController(event: { [weak self] name, value in self?.emit(name, value) })
        guard let indexURL = Bundle.main.url(forResource: "index", withExtension: "html", subdirectory: "web") else {
            showLoadError("共享界面资源缺失，请检查 Xcode 工程中的 web 资源目录。")
            return
        }
        webRootURL = indexURL.deletingLastPathComponent()
        webView.loadFileURL(indexURL, allowingReadAccessTo: webRootURL!)
    }

    deinit {
        webView?.configuration.userContentController.removeScriptMessageHandler(forName: bridgeName)
        ble?.disconnect()
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.name == bridgeName,
              message.frameInfo.isMainFrame,
              message.frameInfo.request.url?.isFileURL == true,
              let body = message.body as? [String: Any],
              let id = body["id"] as? String,
              let action = body["action"] as? String else { return }
        let payload = body["payload"] as? [String: Any] ?? [:]
        dispatch(action, payload: payload, id: id)
    }

    func webView(_ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction, decisionHandler: @escaping (WKNavigationActionPolicy) -> Void) {
        guard let url = navigationAction.request.url, url.isFileURL, let root = webRootURL,
              url.standardizedFileURL.path.hasPrefix(root.standardizedFileURL.path + "/") || url.standardizedFileURL == root.standardizedFileURL else {
            decisionHandler(.cancel)
            return
        }
        decisionHandler(.allow)
    }

    private func dispatch(_ action: String, payload: [String: Any], id: String) {
        switch action {
        case "scan":
            if let error = ble.startScan() { answer(id, false, error) } else { answer(id, true, [:]) }
        case "stopScan":
            ble.stopScan(); answer(id, true, [:])
        case "connect":
            guard let identifier = payload["id"] as? String else { answer(id, false, "设备标识无效。"); return }
            ble.connect(identifier: identifier) { [weak self] error in
                if let error { self?.answer(id, false, error) } else { self?.answer(id, true, [:]) }
            }
        case "disconnect":
            ble.disconnect(); answer(id, true, [:])
        case "readConfig":
            ble.readJSON(for: ProtocolUUID.config) { [weak self] data, error in
                guard let self else { return }
                if let error { self.answer(id, false, error); return }
                do { self.answer(id, true, try JSONSerialization.jsonObject(with: data ?? Data())) }
                catch { self.answer(id, false, "设备配置格式无效。") }
            }
        case "readStatus":
            ble.readJSON(for: ProtocolUUID.status) { [weak self] data, error in
                guard let self else { return }
                if let error { self.answer(id, false, error); return }
                guard let data, let status = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else {
                    self.answer(id, false, "设备状态格式无效。"); return
                }
                self.ble.publishStatus(status)
                self.answer(id, true, [:])
            }
        case "saveConfig":
            guard let config = payload["config"] as? [String: Any],
                  (config["schemaVersion"] as? Int) == 1 else {
                answer(id, false, "配置版本或格式无效."); return
            }
            if let nameError = deviceNameError(config["deviceName"] as? String ?? "") { answer(id, false, nameError); return }
            guard let data = try? JSONSerialization.data(withJSONObject: config, options: [.sortedKeys]) else {
                answer(id, false, "配置版本或格式无效."); return
            }
            ble.writeJSON(data, characteristic: ProtocolUUID.config) { [weak self] error in
                if let error { self?.answer(id, false, error) } else { self?.answer(id, true, [:]) }
            }
        case "sendWifi":
            let credentials: [String: Any] = ["ssid": payload["ssid"] as? String ?? "", "password": payload["password"] as? String ?? ""]
            guard let data = try? JSONSerialization.data(withJSONObject: credentials), data.count <= 256 else {
                answer(id, false, "Wi-Fi 凭据 JSON 超过 256 字节上限。"); return
            }
            ble.writeJSON(data, characteristic: ProtocolUUID.wifi) { [weak self] error in
                if let error { self?.answer(id, false, "Wi-Fi 凭据发送失败，请确认系统配对已完成。") }
                else { self?.answer(id, true, [:]) }
            }
        case "rename":
            let name = (payload["name"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            if let nameError = deviceNameError(name) { answer(id, false, nameError); return }
            sendControl(["schemaVersion": 1, "op": "rename", "name": name], id: id)
        case "authorizeOTA":
            sendControl(["schemaVersion": 1, "op": "ota.authorize"], id: id)
        case "uploadFirmware":
            uploadFirmware(payload, id: id)
        default:
            answer(id, false, "不支持的原生操作。");
        }
    }

    private func sendControl(_ command: [String: Any], id: String) {
        guard let data = try? JSONSerialization.data(withJSONObject: command) else { answer(id, false, "控制命令格式无效。"); return }
        ble.writeJSON(data, characteristic: ProtocolUUID.control) { [weak self] error in
            if let error { self?.answer(id, false, error) } else { self?.answer(id, true, [:]) }
        }
    }

    /// 名称规则见 protocol/README.md：1..24 个 Unicode 字符，UTF-8 编码后不超过 96 字节，禁止控制字符。
    private func deviceNameError(_ name: String) -> String? {
        if name.isEmpty { return "设备名称不能为空。" }
        if name.unicodeScalars.count > 24 { return "设备名称最多 24 个 Unicode 字符。" }
        if name.utf8.count > 96 { return "设备名称编码后不能超过 96 个 UTF-8 字节。" }
        if name.unicodeScalars.contains(where: { $0.value < 0x20 || (0x7F...0x9F).contains($0.value) }) { return "设备名称不能包含控制字符。" }
        return nil
    }

    /// OTA 状态码提示见 protocol/README.md 的状态码表；401/403 由调用方转成重新授权。
    private func otaErrorMessage(_ code: Int) -> String {
        switch code {
        case 400: return "设备拒绝固件：镜像为空、非 ESP-IDF app 镜像或校验失败（HTTP 400）。"
        case 404: return "设备未提供 OTA 接口 /api/v1/ota（HTTP 404），请确认设备固件版本。"
        case 405: return "设备拒绝 POST 方法（HTTP 405）。"
        case 409: return "设备正在接收固件，请稍后重试（HTTP 409）。"
        case 413: return "固件镜像超过 1,966,080 字节，设备拒绝接收（HTTP 413）。"
        case 500: return "设备写入或切换启动分区失败，启动分区未改变（HTTP 500）。"
        default: return "设备拒绝固件上传（HTTP \(code)）。"
        }
    }

    private func uploadFirmware(_ payload: [String: Any], id: String) {
        guard ble.isConnected,
              ble.wifiConnected,
              let ip = payload["ipv4"] as? String, isIPv4(ip), ip == ble.deviceIPv4,
              let token = payload["token"] as? String, !token.isEmpty, token.utf8.count <= 2048,
              token.utf8.allSatisfy({ byte in (48...57).contains(byte) || (65...90).contains(byte) || (97...122).contains(byte) || [45, 46, 95, 126, 43, 47, 61].contains(byte) }),
              let fileName = payload["fileName"] as? String, fileName.lowercased().hasSuffix(".bin"),
              let base64 = payload["base64"] as? String, base64.utf8.count <= 2621440,
              let data = Data(base64Encoded: base64), !data.isEmpty, data.count <= 1_966_080 else {
            answer(id, false, "请检查蓝牙连接、Wi-Fi 地址、固件文件和 OTA 授权后重试。")
            return
        }
        guard isOnSameWiFiSubnet(ip) else { answer(id, false, "手机与设备不在同一 Wi-Fi 网段，请连接到设备所在网络。"); return }
        var components = URLComponents()
        components.scheme = "http"
        components.host = ip
        components.path = "/api/v1/ota"
        guard let url = components.url else { answer(id, false, "设备局域网地址无效。"); return }

        var request = URLRequest(url: url)
        request.httpMethod = "POST"
        request.setValue("application/octet-stream", forHTTPHeaderField: "Content-Type")
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.timeoutInterval = 70
        emit("otaProgress", ["state": "uploading", "progressPercent": 0])
        let session = URLSession(configuration: .ephemeral, delegate: NoRedirectDelegate(), delegateQueue: .main)
        activeOTASession = session
        let task = session.uploadTask(with: request, from: data) { [weak self] responseData, response, error in
            guard let self else { return }
            defer { self.activeOTASession?.finishTasksAndInvalidate(); self.activeOTASession = nil }
            if error != nil { self.answer(id, false, "局域网 OTA 上传失败，请检查 Wi-Fi、设备地址与授权状态。"); return }
            guard let http = response as? HTTPURLResponse else { self.answer(id, false, "设备未返回有效 OTA 响应。"); return }
            if http.statusCode == 401 || http.statusCode == 403 { self.answer(id, false, "OTA_AUTH_REQUIRED"); return }
            guard (200...299).contains(http.statusCode) else { self.answer(id, false, self.otaErrorMessage(http.statusCode)); return }
            let responseJSON: [String: Any]
            if let responseData, let parsed = try? JSONSerialization.jsonObject(with: responseData) as? [String: Any] { responseJSON = parsed }
            else { responseJSON = [:] }
            self.emit("otaProgress", ["state": responseJSON["state"] as? String ?? "uploaded", "progressPercent": responseJSON["progressPercent"] as? Double ?? 100])
            self.answer(id, true, ["message": "固件已上传，设备正在校验并切换版本。"])
        }
        let timer = Timer.scheduledTimer(withTimeInterval: 0.16, repeats: true) { [weak self, weak task] timer in
            guard let self, let task else { timer.invalidate(); return }
            let expected = task.countOfBytesExpectedToSend
            let sent = task.countOfBytesSent
            let percent = expected > 0 ? min(99, Double(sent) * 100 / Double(expected)) : 0
            self.emit("otaProgress", ["state": "uploading", "progressPercent": percent])
            if task.state == .completed { timer.invalidate() }
        }
        _ = timer
        task.resume()
    }

    private func isIPv4(_ address: String) -> Bool {
        var parsed = in_addr()
        return address.withCString { inet_pton(AF_INET, $0, &parsed) == 1 }
    }

    private func isOnSameWiFiSubnet(_ targetText: String) -> Bool {
        var target = in_addr()
        guard targetText.withCString({ inet_pton(AF_INET, $0, &target) }) == 1 else { return false }
        let targetBytes = withUnsafeBytes(of: &target) { Array($0) }
        var interfaces: UnsafeMutablePointer<ifaddrs>?
        guard getifaddrs(&interfaces) == 0, let first = interfaces else { return false }
        defer { freeifaddrs(interfaces) }
        var cursor: UnsafeMutablePointer<ifaddrs>? = first
        while let item = cursor {
            let interface = item.pointee
            cursor = interface.ifa_next
            guard let name = interface.ifa_name, String(cString: name) == "en0",
                  (interface.ifa_flags & UInt32(IFF_UP)) != 0,
                  let address = interface.ifa_addr, let mask = interface.ifa_netmask,
                  address.pointee.sa_family == UInt8(AF_INET), mask.pointee.sa_family == UInt8(AF_INET) else { continue }
            let localBytes = withUnsafePointer(to: address.pointee) { pointer in
                pointer.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { withUnsafeBytes(of: $0.pointee.sin_addr) { Array($0) } }
            }
            let maskBytes = withUnsafePointer(to: mask.pointee) { pointer in
                pointer.withMemoryRebound(to: sockaddr_in.self, capacity: 1) { withUnsafeBytes(of: $0.pointee.sin_addr) { Array($0) } }
            }
            guard localBytes.count == 4, maskBytes.count == 4, targetBytes.count == 4 else { continue }
            if zip(zip(localBytes, targetBytes), maskBytes).allSatisfy({ entry in (entry.0.0 & entry.1) == (entry.0.1 & entry.1) }) { return true }
        }
        return false
    }

    private func answer(_ id: String, _ ok: Bool, _ value: Any?) {
        guard JSONSerialization.isValidJSONObject(["value": value ?? NSNull()]),
              let data = try? JSONSerialization.data(withJSONObject: value ?? NSNull(), options: [.fragmentsAllowed]),
              let json = String(data: data, encoding: .utf8) else { return }
        let script = "window.thermoNativeResult(\(quoted(id)),\(ok),\(json))"
        DispatchQueue.main.async { [weak self] in self?.webView?.evaluateJavaScript(script) }
    }

    private func emit(_ name: String, _ value: Any) {
        guard let data = try? JSONSerialization.data(withJSONObject: value, options: [.fragmentsAllowed]),
              let json = String(data: data, encoding: .utf8) else { return }
        let script = "window.thermoNativeEvent(\(quoted(name)),\(json))"
        DispatchQueue.main.async { [weak self] in self?.webView?.evaluateJavaScript(script) }
    }

    private func quoted(_ value: String) -> String {
        guard let data = try? JSONSerialization.data(withJSONObject: [value]),
              let encoded = String(data: data, encoding: .utf8) else { return "\"\"" }
        return String(encoded.dropFirst().dropLast())
    }

    private func showLoadError(_ message: String) {
        let label = UILabel()
        label.text = message
        label.textColor = .white
        label.textAlignment = .center
        label.numberOfLines = 0
        label.translatesAutoresizingMaskIntoConstraints = false
        view.addSubview(label)
        NSLayoutConstraint.activate([
            label.leadingAnchor.constraint(equalTo: view.leadingAnchor, constant: 24),
            label.trailingAnchor.constraint(equalTo: view.trailingAnchor, constant: -24),
            label.centerYAnchor.constraint(equalTo: view.centerYAnchor)
        ])
    }
}

private final class BLEController: NSObject, CBCentralManagerDelegate, CBPeripheralDelegate {
    private struct BLETransaction {
        let run: (UInt64) -> Void
        let cancel: (String) -> Void
    }

    private let event: (String, Any) -> Void
    private var central: CBCentralManager!
    private var peripherals: [String: CBPeripheral] = [:]
    private var peripheral: CBPeripheral?
    private var characteristics: [CBUUID: CBCharacteristic] = [:]
    private var pendingConnect: ((String?) -> Void)?
    private var pendingRead: ((Data?, String?) -> Void)?
    private var pendingWrite: ((String?) -> Void)?
    private var pendingReadCharacteristic: CBCharacteristic?
    private var pendingWriteCharacteristic: CBCharacteristic?
    private var pendingReadGeneration: UInt64?
    private var pendingWriteGeneration: UInt64?
    private var pendingReadTimeout: DispatchWorkItem?
    private var pendingWriteTimeout: DispatchWorkItem?
    private var transactionQueue: [BLETransaction] = []
    private var transactionActive = false
    private var activeTransactionCancel: ((String) -> Void)?
    private var transactionGeneration: UInt64 = 0
    private var secureReady = false
    private var latestStatus: [String: Any]?
    private var isScanning = false

    var isConnected: Bool { secureReady && peripheral?.state == .connected }
    var wifiConnected: Bool { (latestStatus?["wifi"] as? [String: Any])?["connected"] as? Bool == true }
    var deviceIPv4: String? { (latestStatus?["wifi"] as? [String: Any])?["ipv4"] as? String }

    init(event: @escaping (String, Any) -> Void) {
        self.event = event
        super.init()
        central = CBCentralManager(delegate: self, queue: .main, options: [CBCentralManagerOptionShowPowerAlertKey: true])
    }

    func centralManagerDidUpdateState(_ central: CBCentralManager) {
        if central.state == .poweredOn { return }
        let wasReady = secureReady
        stopScan()
        disconnectCurrentOnly()
        if wasReady { event("disconnected", [:]) }
        event("error", ["message": central.state == .unauthorized
            ? "请在系统设置中允许蓝牙访问。"
            : "请打开蓝牙并重试。"])
    }

    func startScan() -> String? {
        guard central.state == .poweredOn else { return "请先打开系统蓝牙。" }
        stopScan()
        peripherals.removeAll()
        isScanning = true
        central.scanForPeripherals(withServices: [ProtocolUUID.service], options: [CBCentralManagerScanOptionAllowDuplicatesKey: false])
        event("scanState", ["scanning": true])
        return nil
    }

    func stopScan() {
        if isScanning { central.stopScan() }
        isScanning = false
        event("scanState", ["scanning": false])
    }

    func connect(identifier: String, completion: @escaping (String?) -> Void) {
        guard pendingConnect == nil, let id = UUID(uuidString: identifier), let device = peripherals[identifier], device.identifier == id else {
            completion("请先扫描并选择发现的温控器。"); return
        }
        if device === peripheral, isConnected { completion(nil); return }
        guard central.state == .poweredOn, device.state == .disconnected else {
            completion("蓝牙正在断开，请稍后重试。"); return
        }
        stopScan()
        disconnectCurrentOnly(cancelConnection: true)
        peripheral = device
        pendingConnect = completion
        central.connect(device, options: nil)
    }

    func disconnect() {
        stopScan()
        disconnectCurrentOnly(cancelConnection: true)
        event("disconnected", [:])
    }

    private func disconnectCurrentOnly(cancelConnection: Bool = false,
                                       message: String = "蓝牙连接已重置。") {
        transactionGeneration &+= 1
        let old = peripheral
        peripheral = nil
        old?.delegate = nil
        if cancelConnection, let old, old.state == .connected || old.state == .connecting {
            central.cancelPeripheralConnection(old)
        }
        secureReady = false
        latestStatus = nil
        characteristics.removeAll()

        let connectCallback = pendingConnect
        pendingConnect = nil
        let activeCancel = activeTransactionCancel
        activeTransactionCancel = nil
        let queuedCancels = transactionQueue.map(\.cancel)
        transactionQueue.removeAll()
        transactionActive = false

        // 由事务统一取消，避免 GATT 回调重复完成请求。
        pendingReadTimeout?.cancel(); pendingReadTimeout = nil
        pendingWriteTimeout?.cancel(); pendingWriteTimeout = nil
        pendingRead = nil
        pendingReadCharacteristic = nil
        pendingReadGeneration = nil
        pendingWrite = nil
        pendingWriteCharacteristic = nil
        pendingWriteGeneration = nil

        connectCallback?(message)
        activeCancel?(message)
        queuedCancels.forEach { $0(message) }
    }

    func centralManager(_ central: CBCentralManager, didDiscover device: CBPeripheral, advertisementData: [String: Any], rssi RSSI: NSNumber) {
        let identifier = device.identifier.uuidString
        peripherals[identifier] = device
        let name = device.name ?? advertisementData[CBAdvertisementDataLocalNameKey] as? String ?? ""
        event("deviceFound", ["id": identifier, "name": name, "rssi": RSSI.intValue])
    }

    func centralManager(_ central: CBCentralManager, didConnect device: CBPeripheral) {
        guard device === peripheral, pendingConnect != nil else { central.cancelPeripheralConnection(device); return }
        device.delegate = self
        device.discoverServices([ProtocolUUID.service])
    }

    func centralManager(_ central: CBCentralManager, didFailToConnect device: CBPeripheral, error: Error?) {
        guard device === peripheral else { return }
        disconnectCurrentOnly(message: "无法连接设备，请重新扫描。")
        event("error", ["message": "无法连接设备，请确认系统蓝牙配对。"])
    }

    func centralManager(_ central: CBCentralManager, didDisconnectPeripheral device: CBPeripheral, error: Error?) {
        guard device === peripheral, device.state == .disconnected else { return }
        let wasReady = secureReady
        disconnectCurrentOnly()
        if wasReady { event("disconnected", [:]) }
    }

    func peripheral(_ peripheral: CBPeripheral, didDiscoverServices error: Error?) {
        guard peripheral === self.peripheral, pendingConnect != nil else { return }
        guard error == nil, let service = peripheral.services?.first(where: { $0.uuid == ProtocolUUID.service }) else {
            failPairing("温控器协议服务不可用，请检查设备版本。"); return
        }
        peripheral.discoverCharacteristics([ProtocolUUID.config, ProtocolUUID.wifi, ProtocolUUID.status, ProtocolUUID.control], for: service)
    }

    func peripheral(_ peripheral: CBPeripheral, didDiscoverCharacteristicsFor service: CBService, error: Error?) {
        guard peripheral === self.peripheral, pendingConnect != nil else { return }
        guard error == nil, let found = service.characteristics else { failPairing("温控器 GATT 特征发现失败。"); return }
        characteristics = Dictionary(uniqueKeysWithValues: found.map { ($0.uuid, $0) })
        guard let config = characteristics[ProtocolUUID.config],
              characteristics[ProtocolUUID.wifi] != nil,
              characteristics[ProtocolUUID.status] != nil,
              characteristics[ProtocolUUID.control] != nil else { failPairing("温控器 GATT 特征不完整。"); return }
        guard config.properties.contains(.read) && config.properties.contains(.write),
              let status = characteristics[ProtocolUUID.status], status.properties.contains(.read) && status.properties.contains(.write),
              characteristics[ProtocolUUID.wifi]?.properties.contains(.write) == true,
              characteristics[ProtocolUUID.control]?.properties.contains(.write) == true else {
            failPairing("CONFIG/STATUS 必须可读可写，WIFI/CONTROL 必须可写。"); return
        }
        // Read the protected CONFIG snapshot first to trigger system pairing.
        let generation = transactionGeneration
        readJSON(for: ProtocolUUID.config) { [weak self] data, error in
            guard let self, self.transactionGeneration == generation else { return }
            guard error == nil, let data,
                  let config = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any],
                  config["schemaVersion"] as? Int == 1 else {
                self.failPairing("蓝牙链路尚未完成加密配对。请接受系统配对提示后重连。")
                return
            }
            self.secureReady = true
            self.pendingConnect?(nil); self.pendingConnect = nil
            self.event("connected", ["id": peripheral.identifier.uuidString, "name": peripheral.name ?? "温控器"])
        }
    }

    func peripheral(_ peripheral: CBPeripheral, didUpdateValueFor characteristic: CBCharacteristic, error: Error?) {
        guard peripheral === self.peripheral,
              characteristic === pendingReadCharacteristic,
              pendingReadGeneration == transactionGeneration,
              let callback = pendingRead else { return }
        pendingReadTimeout?.cancel(); pendingReadTimeout = nil
        pendingRead = nil
        pendingReadCharacteristic = nil
        pendingReadGeneration = nil
        if let error { callback(nil, "GATT 读取失败，请检查设备配对与加密状态。"); _ = error }
        else { callback(characteristic.value, nil) }
    }

    func peripheral(_ peripheral: CBPeripheral, didWriteValueFor characteristic: CBCharacteristic, error: Error?) {
        guard peripheral === self.peripheral,
              characteristic === pendingWriteCharacteristic,
              pendingWriteGeneration == transactionGeneration,
              let callback = pendingWrite else { return }
        pendingWriteTimeout?.cancel(); pendingWriteTimeout = nil
        pendingWrite = nil
        pendingWriteCharacteristic = nil
        pendingWriteGeneration = nil
        if error != nil { callback("GATT 写入失败，请检查系统配对与加密状态。") }
        else { callback(nil) }
    }

    func publishStatus(_ status: [String: Any]) {
        guard (status["schemaVersion"] as? Int) == 1 else { return }
        latestStatus = status
        event("status", status)
    }

    /// 协议为每个特征规定的 JSON 上限，见 protocol/README.md。
    private func jsonLimit(for uuid: CBUUID) -> Int {
        if uuid == ProtocolUUID.config { return 4096 }
        if uuid == ProtocolUUID.wifi { return 256 }
        if uuid == ProtocolUUID.control { return 256 }
        if uuid == ProtocolUUID.status { return 1024 }
        return 65535
    }

    func readJSON(for uuid: CBUUID, completion: @escaping (Data?, String?) -> Void) {
        var completed = false
        let report: (Data?, String?) -> Void = { data, error in
            guard !completed else { return }
            completed = true
            completion(data, error)
        }
        enqueueTransaction(onCancel: { report(nil, $0) }) { [weak self] generation in
            guard let self, self.canAccess(uuid), let characteristic = self.characteristics[uuid] else {
                report(nil, "请先配对并连接设备。")
                self?.finishTransaction(generation: generation); return
            }
            var snapshot = Data()
            self.rawWrite(Data([0x03]), characteristic: characteristic, generation: generation) { writeError in
                guard self.transactionGeneration == generation else { return }
                if let writeError { report(nil, writeError); self.finishTransaction(generation: generation); return }
                func readNext() {
                    guard self.transactionGeneration == generation else { return }
                    self.rawRead(characteristic, generation: generation) { frame, readError in
                        guard self.transactionGeneration == generation else { return }
                        guard let frame, readError == nil, frame.count >= 2, frame.count <= 20,
                              frame[0] == 0x04 || frame[0] == 0x05 else {
                            report(nil, readError ?? "设备返回的分片帧无效。")
                            self.finishTransaction(generation: generation); return
                        }
                        snapshot.append(frame.dropFirst())
                        let limit = self.jsonLimit(for: uuid)
                        guard snapshot.count <= limit else {
                            report(nil, "设备快照超过 \(limit) 字节。")
                            self.finishTransaction(generation: generation); return
                        }
                        if frame[0] == 0x04 { readNext(); return }
                        guard let object = (try? JSONSerialization.jsonObject(with: snapshot)) as? [String: Any],
                              object["schemaVersion"] as? Int == 1 else {
                            report(nil, "设备返回 JSON 格式或版本无效。")
                            self.finishTransaction(generation: generation); return
                        }
                        report(snapshot, nil)
                        self.finishTransaction(generation: generation)
                    }
                }
                readNext()
            }
        }
    }

    func writeJSON(_ data: Data, characteristic uuid: CBUUID, completion: @escaping (String?) -> Void) {
        let limit = jsonLimit(for: uuid)
        guard !data.isEmpty, data.count <= limit else { completion("JSON 写入长度必须为 1–\(limit) 字节。"); return }
        var completed = false
        let report: (String?) -> Void = { error in
            guard !completed else { return }
            completed = true
            completion(error)
        }
        enqueueTransaction(onCancel: report) { [weak self] generation in
            guard let self, self.canAccess(uuid), let characteristic = self.characteristics[uuid] else {
                report("请先配对并连接设备。")
                self?.finishTransaction(generation: generation); return
            }
            var header = Data([0x01])
            header.append(UInt8(data.count & 0xff))
            header.append(UInt8((data.count >> 8) & 0xff))
            self.rawWrite(header, characteristic: characteristic, generation: generation) { headerError in
                guard self.transactionGeneration == generation else { return }
                if let headerError { report(headerError); self.finishTransaction(generation: generation); return }
                var offset = 0
                func writeNext() {
                    guard self.transactionGeneration == generation else { return }
                    let count = min(19, data.count - offset)
                    var frame = Data([0x02])
                    frame.append(data[offset..<(offset + count)])
                    offset += count
                    self.rawWrite(frame, characteristic: characteristic, generation: generation) { frameError in
                        guard self.transactionGeneration == generation else { return }
                        if let frameError { report(frameError); self.finishTransaction(generation: generation) }
                        else if offset < data.count { writeNext() }
                        else { report(nil); self.finishTransaction(generation: generation) }
                    }
                }
                writeNext()
            }
        }
    }

    private func canAccess(_ uuid: CBUUID) -> Bool {
        peripheral?.state == .connected && characteristics[uuid] != nil
    }

    private func enqueueTransaction(onCancel cancel: @escaping (String) -> Void,
                                    _ transaction: @escaping (UInt64) -> Void) {
        transactionQueue.append(BLETransaction(run: transaction, cancel: cancel))
        runNextTransaction()
    }

    private func runNextTransaction() {
        guard !transactionActive, !transactionQueue.isEmpty else { return }
        let transaction = transactionQueue.removeFirst()
        transactionActive = true
        activeTransactionCancel = transaction.cancel
        transaction.run(transactionGeneration)
    }

    private func finishTransaction(generation: UInt64) {
        guard transactionActive, generation == transactionGeneration else { return }
        transactionActive = false
        activeTransactionCancel = nil
        runNextTransaction()
    }

    private func rawRead(_ characteristic: CBCharacteristic, generation: UInt64,
                         completion: @escaping (Data?, String?) -> Void) {
        guard generation == transactionGeneration,
              let peripheral, peripheral.state == .connected else {
            completion(nil, "蓝牙已断开。"); return
        }
        guard pendingRead == nil, pendingWrite == nil else {
            completion(nil, "设备正在处理其他蓝牙操作。"); return
        }
        pendingRead = completion
        pendingReadCharacteristic = characteristic
        pendingReadGeneration = generation
        let timeout = DispatchWorkItem { [weak self] in
            guard let self, self.pendingReadGeneration == generation else { return }
            // CoreBluetooth 回调不携带请求 ID，超时时必须重置链路。
            self.disconnectCurrentOnly(cancelConnection: true, message: "GATT 读取超时，请重新连接。")
            self.event("disconnected", [:])
        }
        pendingReadTimeout = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + 15, execute: timeout)
        peripheral.readValue(for: characteristic)
    }

    private func rawWrite(_ data: Data, characteristic: CBCharacteristic, generation: UInt64,
                          completion: @escaping (String?) -> Void) {
        guard generation == transactionGeneration,
              let peripheral, peripheral.state == .connected else {
            completion("蓝牙已断开。"); return
        }
        guard data.count > 0, data.count <= 20, characteristic.properties.contains(.write) else {
            completion("GATT 写入帧无效或超过 20 字节。"); return
        }
        guard pendingRead == nil, pendingWrite == nil else {
            completion("设备正在处理其他蓝牙操作。"); return
        }
        pendingWrite = completion
        pendingWriteCharacteristic = characteristic
        pendingWriteGeneration = generation
        let timeout = DispatchWorkItem { [weak self] in
            guard let self, self.pendingWriteGeneration == generation else { return }
            // CoreBluetooth 回调不携带请求 ID，超时时必须重置链路。
            self.disconnectCurrentOnly(cancelConnection: true, message: "GATT 写入超时，请重新连接。")
            self.event("disconnected", [:])
        }
        pendingWriteTimeout = timeout
        DispatchQueue.main.asyncAfter(deadline: .now() + 15, execute: timeout)
        peripheral.writeValue(data, for: characteristic, type: .withResponse)
    }

    private func failPairing(_ message: String) {
        disconnectCurrentOnly(cancelConnection: true, message: message)
        event("error", ["message": message])
    }
}
