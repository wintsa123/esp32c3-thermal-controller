import CoreBluetooth
import Foundation
import UIKit
import WebKit

private final class WeakScriptMessageHandler: NSObject, WKScriptMessageHandler {
    weak var delegate: WKScriptMessageHandler?

    init(_ delegate: WKScriptMessageHandler) {
        self.delegate = delegate
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        delegate?.userContentController(userContentController, didReceive: message)
    }
}
private enum ProtocolUUID {
    static let service = CBUUID(string: "a34f0000-7b8c-4d1a-9e22-6f83e0d10000")
    static let config = CBUUID(string: "a34f0001-7b8c-4d1a-9e22-6f83e0d10000")
    static let status = CBUUID(string: "a34f0003-7b8c-4d1a-9e22-6f83e0d10000")
    static let control = CBUUID(string: "a34f0004-7b8c-4d1a-9e22-6f83e0d10000")
}

private struct AppDiagnostics {
    private let entryLimit = 120
    private var entries: [(time: Date, message: String)] = []
    private var lastHotspotStatus: String?

    mutating func record(_ message: String) {
        let now = Date()
        if let last = entries.last, last.message == message, now.timeIntervalSince(last.time) < 10 { return }
        entries.append((now, message))
        if entries.count > entryLimit { entries.removeFirst() }
    }

    mutating func resetHotspotStatus() {
        lastHotspotStatus = nil
    }

    mutating func recordHotspotStatus(_ status: [String: Any]) {
        guard status["schemaVersion"] as? Int == 1 else { return }
        let message: String
        if let wifi = status["wifi"] as? [String: Any],
           let enabled = wifi["enabled"] as? Bool, let running = wifi["apActive"] as? Bool {
            // 只记录状态和已知故障。原始 STATUS 含有热点密码及 OTA 令牌。
            let setting = enabled ? "开启" : "关闭"
            let state = running ? "运行中" : "未运行"
            let error = wifi["error"] as? String
            let failure: String
            switch error {
            case "wifi_start_failed": failure = "，固件报告启动失败（wifi_start_failed）"
            case "wifi_ap_link_down": failure = "，固件报告热点掉线（wifi_ap_link_down）"
            case nil: failure = ""
            default: failure = "，固件报告未知热点错误"
            }
            message = "热点设定\(setting)，设备热点\(state)\(failure)。"
        } else {
            message = "设备未报告热点开关和运行状态。"
        }
        guard message != lastHotspotStatus else { return }
        lastHotspotStatus = message
        record(message)
    }

    var text: String {
        let formatter = ISO8601DateFormatter()
        return entries.map { "\(formatter.string(from: $0.time))  \($0.message)" }.joined(separator: "\n")
    }
}

final class MainViewController: UIViewController, WKScriptMessageHandler, WKNavigationDelegate, WKUIDelegate {
    private var webView: WKWebView!
    private var ble: BLEController!
    private let bridgeName = "thermo"
    private static let outputSetupChannels: Set<String> = ["fan_a", "fan_b", "pump"]
    private var webRootURL: URL?
    private var appDiagnostics = AppDiagnostics()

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

        appDiagnostics.record("iOS App 已启动。")
        ble = BLEController(event: { [weak self] name, value in
            guard let self else { return }
            if name == "connected" { self.appDiagnostics.resetHotspotStatus() }
            self.emit(name, value)
        }, log: { [weak self] message in
            self?.appDiagnostics.record(message)
        })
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
                if let error {
                    self.appDiagnostics.record("读取蓝牙状态失败。\(error)")
                    self.answer(id, false, error)
                    return
                }
                guard let data, let status = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] else {
                    self.appDiagnostics.record("读取蓝牙状态失败，设备状态格式无效。")
                    self.answer(id, false, "设备状态格式无效。"); return
                }
                self.appDiagnostics.recordHotspotStatus(status)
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
        case "rename":
            let name = (payload["name"] as? String ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            if let nameError = deviceNameError(name) { answer(id, false, nameError); return }
            sendControl(["schemaVersion": 1, "op": "rename", "name": name], id: id)
        case "setWifiHotspot":
            guard let enabled = payload["enabled"] as? Bool else { answer(id, false, "热点开关必须是布尔值。"); return }
            appDiagnostics.record(enabled ? "通过蓝牙请求开启热点。" : "通过蓝牙请求关闭热点。")
            sendControl(["schemaVersion": 1, "op": "wifi.setEnabled", "enabled": enabled], id: id)
        case "loadOutputSetup":
            guard let key = outputSetupKey(payload) else {
                answer(id, false, "设备标识无效。")
                return
            }
            let stored = UserDefaults.standard.dictionary(forKey: key) ?? [:]
            var outputs: [String: String] = [:]
            for channel in Self.outputSetupChannels { outputs[channel] = stored[channel] as? String }
            answer(id, true, ["outputs": outputs])
        case "saveOutputSetup":
            guard let key = outputSetupKey(payload) else {
                answer(id, false, "设备标识无效。")
                return
            }
            guard let outputs = payload["outputs"] as? [String: String],
                  outputs.keys.allSatisfy(Self.outputSetupChannels.contains) else {
                answer(id, false, "输出接线配置格式无效。")
                return
            }
            UserDefaults.standard.set(outputs, forKey: key)
            answer(id, true, [:])
        case "loadAppLogs":
            answer(id, true, ["text": appDiagnostics.text])
        case "exportAppLogs":
            exportAppLogs(payload, id: id)
        default:
            answer(id, false, "不支持的原生操作。");
        }
    }

    private func sendControl(_ command: [String: Any], id: String) {
        guard let data = try? JSONSerialization.data(withJSONObject: command) else { answer(id, false, "控制命令格式无效。"); return }
        let isHotspotCommand = command["op"] as? String == "wifi.setEnabled"
        ble.writeJSON(data, characteristic: ProtocolUUID.control) { [weak self] error in
            guard let self else { return }
            if isHotspotCommand {
                if let error { self.appDiagnostics.record("热点设置写入失败。\(error)") }
                else { self.appDiagnostics.record("设备已确认保存热点设定。") }
            }
            if let error { self.answer(id, false, error) } else { self.answer(id, true, [:]) }
        }
    }

    private func outputSetupKey(_ payload: [String: Any]) -> String? {
        guard let deviceID = payload["deviceId"] as? String,
              !deviceID.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else { return nil }
        return "thermo.outputSetup.v1.\(deviceID)"
    }

    private func exportAppLogs(_ payload: [String: Any], id: String) {
        guard let text = payload["text"] as? String, text.utf8.count <= 128 * 1024,
              !text.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            answer(id, false, "日志为空或超过 128 KiB，无法导出。")
            return
        }
        guard viewIfLoaded?.window != nil, presentedViewController == nil else {
            answer(id, false, "系统分享暂不可用，请稍后重试。")
            return
        }

        let files = FileManager.default
        let directory = files.temporaryDirectory.appendingPathComponent(UUID().uuidString, isDirectory: true)
        let url = directory.appendingPathComponent("thermocontrol-logs.txt")
        do {
            try files.createDirectory(at: directory, withIntermediateDirectories: false)
            try Data(text.utf8).write(to: url, options: .atomic)
        } catch {
            try? files.removeItem(at: directory)
            appDiagnostics.record("日志导出失败，无法写入临时文件。")
            answer(id, false, "无法生成日志文件，请稍后重试。")
            return
        }

        let share = UIActivityViewController(activityItems: [url], applicationActivities: nil)
        if let popover = share.popoverPresentationController {
            popover.sourceView = webView
            popover.sourceRect = CGRect(x: webView.bounds.midX, y: webView.bounds.midY, width: 1, height: 1)
        }
        share.completionWithItemsHandler = { [weak self] _, completed, _, error in
            try? files.removeItem(at: directory)
            let message = error != nil ? "系统分享日志失败。" : (completed ? "日志已分享。" : "已取消分享日志。")
            self?.appDiagnostics.record(message)
        }
        // 分享目的地由用户选择，打开分享面板后即回包，避免 Web 桥接等待超时。
        present(share, animated: true) { [weak self] in
            self?.answer(id, true, ["presented": true])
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
    private let log: (String) -> Void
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
    private var isScanning = false

    var isConnected: Bool { secureReady && peripheral?.state == .connected }

    init(event: @escaping (String, Any) -> Void, log: @escaping (String) -> Void) {
        self.event = event
        self.log = log
        super.init()
        central = CBCentralManager(delegate: self, queue: .main, options: [CBCentralManagerOptionShowPowerAlertKey: true])
    }

    func centralManagerDidUpdateState(_ central: CBCentralManager) {
        if central.state == .poweredOn {
            log("系统蓝牙已就绪。")
            return
        }
        log("系统蓝牙不可用（CoreBluetooth 状态 \(central.state.rawValue)）。")
        let wasReady = secureReady
        stopScan()
        disconnectCurrentOnly()
        if wasReady { event("disconnected", [:]) }
        event("error", ["message": central.state == .unauthorized
            ? "请在系统设置中允许蓝牙访问。"
            : "请打开蓝牙并重试。"])
    }

    func startScan() -> String? {
        guard central.state == .poweredOn else {
            log("无法扫描，系统蓝牙未就绪。")
            return "请先打开系统蓝牙。"
        }
        stopScan()
        peripherals.removeAll()
        isScanning = true
        central.scanForPeripherals(withServices: [ProtocolUUID.service], options: [CBCentralManagerScanOptionAllowDuplicatesKey: false])
        log("开始扫描蓝牙温控器。")
        event("scanState", ["scanning": true])
        return nil
    }

    func stopScan() {
        if isScanning {
            central.stopScan()
            log("停止蓝牙扫描，共发现 \(peripherals.count) 台设备。")
        }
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
        log("开始连接蓝牙温控器。")
        central.connect(device, options: nil)
    }

    func disconnect() {
        stopScan()
        disconnectCurrentOnly(cancelConnection: true)
        event("disconnected", [:])
    }

    private func disconnectCurrentOnly(cancelConnection: Bool = false,
                                       message: String = "蓝牙连接已重置。", systemError: Error? = nil) {
        transactionGeneration &+= 1
        let old = peripheral
        if old != nil {
            let code = systemError.map { " CoreBluetooth 错误码 \(($0 as NSError).code)。" } ?? ""
            log(message + code)
        }
        peripheral = nil
        old?.delegate = nil
        if cancelConnection, let old, old.state == .connected || old.state == .connecting {
            central.cancelPeripheralConnection(old)
        }
        secureReady = false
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
        log("蓝牙链路已建立，正在发现 GATT 服务。")
        device.delegate = self
        device.discoverServices([ProtocolUUID.service])
    }

    func centralManager(_ central: CBCentralManager, didFailToConnect device: CBPeripheral, error: Error?) {
        guard device === peripheral else { return }
        disconnectCurrentOnly(message: "无法连接设备，请重新扫描。", systemError: error)
        event("error", ["message": "无法连接设备，请确认系统蓝牙配对。"])
    }

    func centralManager(_ central: CBCentralManager, didDisconnectPeripheral device: CBPeripheral, error: Error?) {
        guard device === peripheral, device.state == .disconnected else { return }
        let wasReady = secureReady
        disconnectCurrentOnly(message: "蓝牙连接已断开。", systemError: error)
        if wasReady { event("disconnected", [:]) }
    }

    func peripheral(_ peripheral: CBPeripheral, didDiscoverServices error: Error?) {
        guard peripheral === self.peripheral, pendingConnect != nil else { return }
        guard error == nil, let service = peripheral.services?.first(where: { $0.uuid == ProtocolUUID.service }) else {
            failPairing("温控器协议服务不可用，请检查设备版本。"); return
        }
        peripheral.discoverCharacteristics([ProtocolUUID.config, ProtocolUUID.status, ProtocolUUID.control], for: service)
    }

    func peripheral(_ peripheral: CBPeripheral, didDiscoverCharacteristicsFor service: CBService, error: Error?) {
        guard peripheral === self.peripheral, pendingConnect != nil else { return }
        guard error == nil, let found = service.characteristics else { failPairing("温控器 GATT 特征发现失败。"); return }
        characteristics = Dictionary(uniqueKeysWithValues: found.map { ($0.uuid, $0) })
        guard let config = characteristics[ProtocolUUID.config],
              characteristics[ProtocolUUID.status] != nil,
              characteristics[ProtocolUUID.control] != nil else { failPairing("温控器 GATT 特征不完整。"); return }
        guard config.properties.contains(.read) && config.properties.contains(.write),
              let status = characteristics[ProtocolUUID.status], status.properties.contains(.read) && status.properties.contains(.write),
              characteristics[ProtocolUUID.control]?.properties.contains(.write) == true else {
            failPairing("CONFIG/STATUS 必须可读可写，CONTROL 必须可写。"); return
        }
        // Read the protected CONFIG snapshot first to trigger system pairing.
        log("GATT 服务已就绪，正在验证加密配对。")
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
            self.log("蓝牙加密链路已就绪，设备可读写。")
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
        event("status", status)
    }

    /// 协议为每个特征规定的 JSON 上限，见 protocol/README.md。
    private func jsonLimit(for uuid: CBUUID) -> Int {
        if uuid == ProtocolUUID.config { return 4096 }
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
