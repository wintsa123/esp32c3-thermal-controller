(() => {
  'use strict';

  const UUIDS = {
    service: 'a34f0000-7b8c-4d1a-9e22-6f83e0d10000',
    config: 'a34f0001-7b8c-4d1a-9e22-6f83e0d10000',
    status: 'a34f0003-7b8c-4d1a-9e22-6f83e0d10000',
    control: 'a34f0004-7b8c-4d1a-9e22-6f83e0d10000'
  };
  const OUTPUTS = [
    { id: 'fan_a', label: '风扇 A', mode: 'four_wire', frequencyHz: 25000, minStartPercent: 25, ppr: 2 },
    { id: 'fan_b', label: '风扇 B', mode: 'four_wire', frequencyHz: 25000, minStartPercent: 25, ppr: 2 },
    { id: 'pump', label: '水泵', mode: 'four_wire', frequencyHz: 25000, minStartPercent: 30, ppr: 2 }
  ];
  const FAULT_LABELS = { ntc_short: '探头短路', ntc_open: '探头断线', adc_error: 'ADC 读取失败', over_temperature: '温度过高' };
  // Rev I / 10 kΩ B3950：配置使用交接规范中的预期工作范围，不是探头的绝对量程。
  const NTC = Object.freeze({ minTemp: 0, maxTemp: 90, minSupply: 2500, maxSupply: 3600 });
  const MAX_CURVE_POINTS = 16;
  const OTA_LABELS = {
    authorized: '等待上传', receiving: '正在上传', uploading: '正在上传', verifying: '正在校验',
    uploaded: '上传完成', applying: '正在重启', failed: '升级未完成'
  };
  const state = {
    devices: new Map(), connected: null, connecting: false, config: defaultConfig(), status: null,
    pending: new Map(), listeners: new Map(), nextId: 0, scanStarted: false,
    file: null, authPending: false, wifiBusy: false, configBusy: false, savedConfig: null,
    bridgeAvailable: false, toastTimer: null, statusPollTimer: null, statusRequestPending: false,
    view: 'device', detail: null, detailOrigin: null, outputId: null,
    outputSetup: {}, curveGroups: [], logsText: '', logsBusy: false, otaAppLogs: []
  };
  const HOME_VIEW = 'device';
  const VIEWS = [HOME_VIEW, 'control', 'settings'];

  function defaultConfig() {
    return {
      schemaVersion: 1, deviceName: '温控器', overTempC: 90, ntcSupplyMv: 3300,
      outputs: OUTPUTS.map(({ label, ...output }) => ({ ...output })),
      groups: [
        { id: 'fan_group', outputs: ['fan_a', 'fan_b'], tachOutput: 'fan_a', curve: [[25, 0], [35, 25], [60, 100]] },
        { id: 'pump_group', outputs: ['pump'], tachOutput: 'pump', curve: [[25, 0], [35, 30], [60, 100]] }
      ]
    };
  }

  function nativeRequest(action, payload = {}) {
    if (!state.bridgeAvailable) return Promise.reject(new Error('此功能需要在 Android 或 iOS 应用中使用。'));
    const id = `r${++state.nextId}`;
    // Android 先等系统配对（60 秒），再等 GATT 初始化（45 秒）；以原生返回的阶段错误为准。
    const androidConnect = action === 'connect' && typeof window.AndroidBridge?.invoke === 'function';
    return new Promise((resolve, reject) => {
      // 导出可能等待用户选择保存位置，原生在写入或取消后回执。
      const timer = action === 'exportAppLogs' ? null : setTimeout(() => {
        state.pending.delete(id);
        reject(new Error('设备响应超时，请检查连接后重试。'));
      }, action === 'uploadFirmware' ? 360000
        : androidConnect || ['readConfig', 'saveConfig'].includes(action) ? 120000 : 20000);
      state.pending.set(id, { resolve, reject, timer });
      try {
        if (window.AndroidBridge && typeof window.AndroidBridge.invoke === 'function') {
          window.AndroidBridge.invoke(action, JSON.stringify(payload), id);
        } else if (window.webkit?.messageHandlers?.thermo) {
          window.webkit.messageHandlers.thermo.postMessage({ id, action, payload });
        } else {
          clearTimeout(timer);
          state.pending.delete(id);
          reject(new Error('原生控制桥不可用。'));
        }
      } catch (_) {
        clearTimeout(timer);
        state.pending.delete(id);
        reject(new Error('无法调用原生控制桥。'));
      }
    });
  }

  function showToast(message) {
    const node = document.getElementById('toast');
    node.textContent = message;
    node.hidden = false;
    clearTimeout(state.toastTimer);
    state.toastTimer = setTimeout(() => { node.hidden = true; }, 3200);
  }

  function showError(message) {
    const node = document.getElementById('error-notice');
    node.textContent = message;
    node.hidden = false;
    window.scrollTo({ top: 0, behavior: 'smooth' });
  }

  function clearError() { document.getElementById('error-notice').hidden = true; }

  // 返回二级页面的入口时恢复原来的焦点和滚动位置。
  function showView(name, options = {}) {
    const target = VIEWS.includes(name) ? name : HOME_VIEW;
    clearError();
    const detail = options.detail && document.querySelector(`#view-${target} [data-detail="${options.detail}"]`);
    state.view = target;
    state.detail = detail?.dataset.detail || null;
    state.detailOrigin = detail ? options.origin || null : null;
    for (const view of VIEWS) {
      const panel = document.getElementById(`view-${view}`);
      const tab = document.getElementById(`tab-${view}`);
      const selected = view === target;
      panel.hidden = !selected;
      tab.setAttribute('aria-selected', String(selected));
      tab.tabIndex = selected ? 0 : -1;
      for (const root of panel.querySelectorAll('[data-view-root]')) root.hidden = selected && !!detail;
      for (const page of panel.querySelectorAll('[data-detail]')) page.hidden = page !== detail;
      if (selected && options.focus) tab.focus({ preventScroll: true });
    }
    document.body.dataset.view = target;
    state.outputId = state.detail === 'outputs' ? options.output : null;
    if (state.detail === 'outputs') renderOutputs();
    if (state.detail === 'logs') void loadLogs();
    detail?.focus({ preventScroll: true });
    window.scrollTo({ top: 0, behavior: 'auto' });
    updateConfigAvailability();
    updateNetworkAvailability();
  }

  function openDetail(button, view, detail, output) {
    showView(view, { detail, output, origin: { view: state.view, button, scrollY: window.scrollY } });
  }

  function back() {
    if (state.detail) {
      const origin = state.detailOrigin;
      showView(origin?.view || state.view);
      window.scrollTo({ top: origin?.scrollY || 0, behavior: 'auto' });
      origin?.button.focus({ preventScroll: true });
    } else if (state.view !== HOME_VIEW) showView(HOME_VIEW, { focus: true });
    else return false;
    return true;
  }

  // 顶栏靠 --safe-top 让开状态栏。原生壳在页面加载完成后注入精确值；
  // 若注入尚未到达且当前内核没有解析出安全区，这里用保守值兜底，避免状态栏压住标题栏。
  function applySafeAreaFallback() {
    const root = document.documentElement;
    const effective = parseFloat(getComputedStyle(root).getPropertyValue('--safe-top')) || 0;
    if (window.AndroidBridge && effective < 8) root.style.setProperty('--safe-top', '26px');
  }

  function setConnection(connected, label) {
    const pill = document.getElementById('connection-pill');
    pill.classList.toggle('connected', connected);
    pill.classList.remove('scanning');
    document.getElementById('connection-label').textContent = label;
    document.getElementById('disconnect-button').disabled = !connected || state.authPending;
    updateConfigAvailability();
    updateNetworkAvailability();
  }

  function updateConfigAvailability() {
    const ready = !!(state.connected && state.savedConfig && !state.configBusy && !state.authPending);
    const outputCount = configuredOutputs().length;
    const hasOutputs = outputCount > 0;
    for (const id of ['save-config-button', 'rename-button']) document.getElementById(id).disabled = !ready;
    document.getElementById('save-config-button-bottom').disabled = !ready || !state.outputId;
    document.getElementById('save-curves-button').disabled = !ready || !hasOutputs;
    document.getElementById('add-group-button').disabled = !ready || !hasOutputs || state.curveGroups.length >= outputCount;
    document.getElementById('read-config-button').disabled = state.configBusy || state.authPending;
    const empty = document.getElementById('curves-empty');
    empty.hidden = hasOutputs;
    empty.textContent = !state.connected ? '请先连接设备。'
      : !state.savedConfig ? '正在等待读取设备配置。' : '请返回调速，选择一个接口并保存接线设置。';
    document.getElementById('config-hint').hidden = !hasOutputs;
  }

  function hotspotState() {
    const wifi = state.status?.wifi;
    return state.connected && typeof wifi?.enabled === 'boolean' && typeof wifi.apActive === 'boolean' ? wifi : null;
  }

  function wifiEndpoint() {
    const wifi = hotspotState();
    return typeof window.AndroidBridge?.invoke === 'function' && wifi?.enabled && wifi.apActive &&
      !wifi.error && validIPv4(wifi.apIpv4) ? wifi.apIpv4 : null;
  }

  function hotspotError(enabled) {
    return enabled ? '设备热点启动失败，可关闭后重试。' : '设备热点关闭失败，请检查设备状态。';
  }

  function updateNetworkAvailability() {
    const wifi = hotspotState();
    const connected = !!state.connected;
    const hasCredentials = wifi?.enabled && wifi.apActive && !wifi.error &&
      typeof wifi.ssid === 'string' && !!wifi.ssid && typeof wifi.password === 'string' && /^\d{8}$/.test(wifi.password);
    const wifiSwitch = document.getElementById('wifi-toggle');
    // 开关回显 ESP 的设定；实际启停以 apActive 为准，不能用点击结果代替回读。
    wifiSwitch.checked = wifi?.enabled === true;
    wifiSwitch.disabled = !wifi || state.wifiBusy || state.authPending;
    document.getElementById('wifi-hotspot').hidden = !hasCredentials;
    document.getElementById('wifi-ap-ssid').textContent = hasCredentials ? wifi.ssid : '—';
    document.getElementById('wifi-ap-password').textContent = hasCredentials ? wifi.password : '—';
    document.getElementById('wifi-state').textContent = !connected ? '未连接设备'
      : state.wifiBusy ? '正在等待设备确认…' : !state.status ? '等待设备状态'
      : !wifi ? '当前固件不支持设备热点'
      : wifi.error ? hotspotError(wifi.enabled)
      : wifi.apActive ? (wifi.enabled ? '热点已开启' : '热点关闭中')
      : wifi.enabled ? '热点启动中' : '热点已关闭';

    const android = typeof window.AndroidBridge?.invoke === 'function';
    const ipv4 = wifiEndpoint();
    const ready = android && !!ipv4;
    document.getElementById('ota-button').disabled = !(connected && state.file && ready && !state.authPending && !state.wifiBusy && !state.configBusy);
    document.getElementById('ota-address').textContent = !android && state.bridgeAvailable ? '当前应用不支持升级'
      : ipv4 ? `设备热点 · ${ipv4}` : '热点地址 —';
    document.getElementById('ota-hint').textContent = !android && state.bridgeAvailable ? '当前 iOS 应用不支持固件升级，请使用 Android 或串口升级。'
      : !connected ? '请先在设置页连接设备蓝牙。'
      : ipv4 ? (hasCredentials ? `请先在手机系统设置连接热点 ${wifi.ssid}，并保持设备蓝牙连接。` : '请先在手机系统设置连接设备热点，并保持设备蓝牙连接。')
      : '请在设置页开启设备热点，并在手机的 Wi-Fi 设置中连接。';
    document.getElementById('firmware-file').disabled = !android || state.authPending;
    document.getElementById('disconnect-button').disabled = !connected || state.authPending;
  }

  function validIPv4(value) {
    if (typeof value !== 'string') return false;
    const parts = value.split('.');
    return parts.length === 4 && parts.every(p => /^\d{1,3}$/.test(p) && Number(p) >= 0 && Number(p) <= 255);
  }

  // 名称规则见 protocol/README.md：1..24 个 Unicode 字符，UTF-8 编码后 ≤96 字节，禁止控制字符。
  function deviceNameError(name) {
    if (!name) return '设备名称不能为空。';
    if (Array.from(name).length > 24) return '设备名称最多 24 个 Unicode 字符。';
    if (new TextEncoder().encode(name).length > 96) return '设备名称编码后不能超过 96 个 UTF-8 字节。';
    if (/[\u0000-\u001F\u007F-\u009F]/.test(name)) return '设备名称不能包含控制字符。';
    return null;
  }

  function emit(eventName, detail) {
    for (const handler of state.listeners.get(eventName) || []) handler(detail);
  }

  function onNativeResult(id, ok, value) {
    const pending = state.pending.get(id);
    if (!pending) return;
    clearTimeout(pending.timer);
    state.pending.delete(id);
    if (ok) pending.resolve(value);
    else pending.reject(new Error(typeof value === 'string' ? value : '操作失败，请重试。'));
  }

  function onNativeEvent(name, value) {
    if (name === 'deviceFound' && value?.id) {
      state.devices.set(value.id, value);
      renderDevices();
    } else if (name === 'scanState') {
      const pill = document.getElementById('connection-pill');
      if (value?.scanning && !state.connected) pill.classList.add('scanning');
      if (!value?.scanning) pill.classList.remove('scanning');
      document.getElementById('scan-button').disabled = !!value?.scanning;
      if (value?.error) showError(value.error);
    } else if (name === 'connected') {
      state.connected = value || {};
      document.getElementById('connected-device').hidden = false;
      document.getElementById('connected-device-name').textContent = state.connected.name || '温控器';
      document.getElementById('device-list').hidden = true;
      setConnection(true, '蓝牙已连接');
      showToast('设备已安全连接');
      startStatusPolling();
      void readConfig(false);
    } else if (name === 'disconnected') {
      clearInterval(state.statusPollTimer);
      state.statusPollTimer = null;
      state.statusRequestPending = false;
      state.connected = null;
      state.status = null;
      state.savedConfig = null;
      state.outputSetup = {};
      applyDraft(defaultConfig());
      document.getElementById('connected-device').hidden = true;
      document.getElementById('device-list').hidden = false;
      setConnection(false, '未连接');
      renderStatus(null);
    } else if (name === 'status') {
      applyStatus(value);
    } else if (name === 'otaProgress') {
      renderOtaProgress(value);
    } else if (name === 'error') {
      showError(value?.message || '设备通信出现问题，请重试。');
    }
    emit(name, value);
  }

  function startStatusPolling() {
    clearInterval(state.statusPollTimer);
    const poll = async () => {
      if (!state.connected || state.statusRequestPending || state.authPending || state.wifiBusy) return;
      state.statusRequestPending = true;
      try { await nativeRequest('readStatus'); }
      catch (_) { /* 轮询失败不连续弹窗，后续周期会自动重试。 */ }
      finally { state.statusRequestPending = false; }
    };
    void poll();
    state.statusPollTimer = setInterval(poll, 1500);
  }

  function applyStatus(status) {
    if (!state.connected || !status || status.schemaVersion !== 1) return;
    state.status = status;
    renderStatus(status);
    updateNetworkAvailability();
  }

  function renderStatus(status) {
    const temperature = status?.temperatureC;
    const reading = Number.isFinite(temperature) ? temperature.toFixed(1) : '—';
    document.getElementById('temperature-value').textContent = reading;
    document.getElementById('temperature-foot').textContent = status ? (temperature == null ? '温度不可用' : '设备本地实时采样') : '等待设备状态';
    document.getElementById('firmware-label').textContent = `固件 ${status?.firmwareVersion || '—'}`;
    for (const id of ['fan_a', 'fan_b', 'pump']) {
      const row = status?.outputs?.[id] || {};
      document.getElementById(`${id.replace('_', '-')}-rpm`).textContent = Number.isFinite(row.rpm) ? String(row.rpm) : '—';
      document.getElementById(`${id.replace('_', '-')}-duty`).textContent = Number.isFinite(row.dutyPercent) ? `${row.dutyPercent}%` : '—';
    }
    const faults = Array.isArray(status?.faults) ? status.faults : [];
    const panel = document.getElementById('fault-panel');
    panel.classList.toggle('has-fault', faults.length > 0);
    document.getElementById('fault-summary').textContent = status ? (faults.length ? `${faults.length} 项需要处理` : '未发现故障') : '等待设备状态';
    const tags = document.getElementById('fault-tags');
    tags.replaceChildren(...faults.map(code => {
      const tag = document.createElement('span');
      tag.className = 'fault-tag';
      tag.textContent = FAULT_LABELS[code] || String(code);
      return tag;
    }));
    if (status?.ota && !state.authPending && status.ota.state !== 'idle') renderOtaProgress(status.ota);
    if (status?.ota?.error && !state.authPending && document.getElementById('ota-result').hidden) {
      showOtaResult(`设备 OTA 错误：${String(status.ota.error)}`, true);
    }
  }

  function renderOtaProgress(status) {
    const label = OTA_LABELS[status?.state];
    if (typeof label !== 'string') return;
    const progress = Math.max(0, Math.min(100, Number(status.progressPercent) || 0));
    document.getElementById('ota-progress-wrap').hidden = false;
    document.getElementById('ota-progress').value = progress;
    document.getElementById('ota-progress-value').textContent = `${Math.round(progress)}%`;
    document.getElementById('ota-progress-label').textContent = label;
  }

  function renderDevices() {
    const list = document.getElementById('device-list');
    if (!state.devices.size) {
      const message = document.createElement('p');
      message.className = 'muted empty-state';
      message.textContent = state.scanStarted ? '未发现设备，请确认温控器已通电并处于蓝牙范围内。' : '扫描附近的温控器，连接后即可读取并保存设置。';
      list.replaceChildren(message);
      return;
    }
    list.replaceChildren(...Array.from(state.devices.values(), device => {
      const row = document.createElement('div'); row.className = 'device-row';
      const info = document.createElement('div');
      const name = document.createElement('strong'); name.textContent = device.name || '未命名温控器';
      const meta = document.createElement('small'); meta.textContent = `信号 ${Number.isFinite(device.rssi) ? device.rssi + ' dBm' : '—'} · ${device.id}`;
      info.append(name, meta);
      const button = document.createElement('button'); button.className = 'button button-secondary'; button.textContent = '配对并连接';
      button.addEventListener('click', () => connectDevice(device));
      row.append(info, button); return row;
    }));
  }

  async function connectDevice(device) {
    if (state.connecting || state.connected) return;
    state.connecting = true;
    clearError();
    setConnection(false, '连接中…');
    try {
      await nativeRequest('connect', { id: device.id });
    } catch (error) {
      if (!state.connected) setConnection(false, '未连接');
      showError(error.message);
    } finally { state.connecting = false; }
  }

  function outputSignature(output) {
    return JSON.stringify([output.mode, output.frequencyHz, Math.fround(output.minStartPercent), output.ppr]);
  }

  function configuredOutputs() {
    if (!state.savedConfig) return [];
    return OUTPUTS.filter(defaultOutput => {
      const output = state.savedConfig.outputs.find(item => item.id === defaultOutput.id);
      if (!output) return false;
      const signature = outputSignature(output);
      // 旧版本没有确认标记，保留已经改动过的接线参数。
      return state.outputSetup[output.id] === signature || signature !== outputSignature(defaultOutput);
    });
  }

  function groupWithOutputs(group, outputs) {
    return { ...group, outputs, tachOutput: outputs.includes(group.tachOutput) ? group.tachOutput : null };
  }

  function nextGroupId(groups, prefix) {
    let id = prefix;
    for (let number = 2; groups.some(group => group.id === id); number++) id = `${prefix}_${number}`;
    return id;
  }

  function resetCurveEditor() {
    const visible = new Set(configuredOutputs().map(output => output.id));
    state.curveGroups = (state.savedConfig?.groups || []).map(group => ({
      ...groupWithOutputs(group, group.outputs.filter(id => visible.has(id))),
      curve: group.curve.map(point => [...point])
    })).filter(group => group.outputs.length);
    renderGroups();
  }

  function collectCurveGroups() {
    const visible = new Set(configuredOutputs().map(output => output.id));
    const groups = [...state.curveGroups];
    for (const saved of state.savedConfig.groups) {
      const hidden = saved.outputs.filter(id => !visible.has(id));
      if (!hidden.length) continue;
      const index = groups.findIndex(group => group.id === saved.id);
      const displayed = groups[index];
      const original = groupWithOutputs(saved, saved.outputs.filter(id => visible.has(id)));
      if (displayed && displayed.tachOutput === original.tachOutput &&
          JSON.stringify(displayed.outputs) === JSON.stringify(original.outputs) &&
          JSON.stringify(displayed.curve) === JSON.stringify(original.curve)) {
        groups[index] = saved;
      } else {
        // 未确认的接口保留原有曲线和测速输入。
        const id = index < 0 ? saved.id : nextGroupId([...state.savedConfig.groups, ...groups], `${hidden[0]}_group`);
        groups.push({ ...groupWithOutputs(saved, hidden), id });
      }
    }
    return groups;
  }

  function renderConfig() {
    document.getElementById('device-name').value = state.config.deviceName || '';
    document.getElementById('over-temp').value = state.config.overTempC;
    document.getElementById('ntc-supply').value = state.config.ntcSupplyMv;
    renderOutputs();
    resetCurveEditor();
  }

  function renderOutputs() {
    const root = document.getElementById('outputs-editor');
    const port = OUTPUTS.find(item => item.id === state.outputId);
    const output = state.config.outputs.find(item => item.id === state.outputId);
    document.getElementById('outputs-title').textContent = port ? `${port.label} 设置` : '输出设置';
    if (!port || !output) { root.replaceChildren(); return; }
    const card = document.createElement('article'); card.className = 'output-card';
    card.setAttribute('aria-labelledby', 'outputs-title');
    const grid = document.createElement('div'); grid.className = 'form-grid';
    const mode = selectField('负载接线', output.mode, [['two_wire','两线供电'],['four_wire','四线风扇'],['independent_pwm','独立 PWM']], value => { output.mode = value; });
    const frequency = numberField('PWM 频率（Hz）', output.frequencyHz, 1, 40000, value => { output.frequencyHz = value; });
    const start = numberField('最小启动（%）', output.minStartPercent, 0, 100, value => { output.minStartPercent = value; });
    const ppr = numberField('测速 PPR', output.ppr, 1, 16, value => { output.ppr = value; });
    grid.append(mode, frequency, start, ppr);
    card.append(grid);
    root.replaceChildren(card);
  }

  function renderGroups() {
    const root = document.getElementById('groups-editor');
    const outputs = configuredOutputs();
    root.replaceChildren(...state.curveGroups.map((group, index) => {
      const card = document.createElement('article'); card.className = 'group-card';
      const top = document.createElement('div'); top.className = 'group-top';
      const groupId = textField('分组 ID', group.id, 'group-id', value => { group.id = value.trim(); });
      const remove = document.createElement('button'); remove.type = 'button'; remove.className = 'remove-group'; remove.textContent = '删除分组';
      remove.disabled = state.curveGroups.length <= 1;
      remove.addEventListener('click', () => { state.curveGroups.splice(index, 1); renderGroups(); });
      top.append(groupId, remove); card.append(top);
      const checkTitle = document.createElement('div'); checkTitle.className = 'curve-title'; checkTitle.textContent = '该组同步输出'; card.append(checkTitle);
      const checks = document.createElement('div'); checks.className = 'group-controls';
      for (const output of outputs) {
        const label = document.createElement('label'); label.className = 'check-row';
        const input = document.createElement('input'); input.type = 'checkbox'; input.checked = group.outputs.includes(output.id);
        input.addEventListener('change', () => {
          group.outputs = group.outputs.filter(id => id !== output.id);
          if (input.checked) group.outputs.push(output.id);
          else if (group.tachOutput === output.id) group.tachOutput = null;
          renderGroups();
        });
        const text = document.createElement('span'); text.textContent = output.label;
        label.append(input, text); checks.append(label);
      }
      card.append(checks);
      const tach = selectField('测速输入', group.tachOutput || '', [['','不使用测速'], ...group.outputs.map(id => [id, OUTPUTS.find(item => item.id === id)?.label || id])], value => { group.tachOutput = value || null; });
      card.append(tach);
      card.append(window.thermoCurveEditor.create(group, { ...NTC, maxPoints: MAX_CURVE_POINTS }));
      return card;
    }));
    updateConfigAvailability();
  }

  function textField(labelText, value, className, onChange) {
    const label = document.createElement('label'); label.textContent = labelText;
    const input = document.createElement('input'); input.type = 'text'; input.value = value || ''; input.maxLength = 32; input.autocomplete = 'off'; input.className = className;
    input.addEventListener('input', () => onChange(input.value)); label.append(input); return label;
  }

  function numberField(labelText, value, min, max, onChange) {
    const label = document.createElement('label'); label.textContent = labelText;
    const input = document.createElement('input'); input.type = 'number'; input.value = value; input.min = min; input.max = max; input.step = 'any';
    input.addEventListener('input', () => onChange(input.valueAsNumber)); label.append(input); return label;
  }

  function selectField(labelText, value, options, onChange) {
    const label = document.createElement('label'); label.textContent = labelText;
    const select = document.createElement('select');
    options.forEach(([key, text]) => { const option = document.createElement('option'); option.value = key; option.textContent = text; option.selected = key === value; select.append(option); });
    select.addEventListener('change', () => onChange(select.value)); label.append(select); return label;
  }

  function collectConfig(section, outputId) {
    const config = { ...state.savedConfig };
    let regrouped = false;
    if (section === 'ntc') {
      config.overTempC = document.getElementById('over-temp').valueAsNumber;
      config.ntcSupplyMv = document.getElementById('ntc-supply').valueAsNumber;
    } else if (section === 'outputs') {
      const draft = state.config.outputs.find(output => output.id === outputId);
      if (!draft) throw new Error('请先选择要设置的输出接口。');
      config.outputs = config.outputs.map(output => output.id === outputId ? draft : output);
      const group = config.groups.find(item => item.outputs.includes(outputId));
      if (group.outputs.some(id => id !== outputId && config.outputs.find(output => output.id === id).frequencyHz !== draft.frequencyHz)) {
        const id = nextGroupId(config.groups, `${outputId}_group`);
        config.groups = config.groups.map(item => item === group ? groupWithOutputs(group, group.outputs.filter(id => id !== outputId)) : item);
        config.groups.push({ ...groupWithOutputs(group, [outputId]), id });
        regrouped = true;
      }
    } else if (section === 'curves') {
      config.groups = collectCurveGroups();
    }
    const { deviceName: name, overTempC, ntcSupplyMv } = config;
    const nameError = deviceNameError(name);
    if (nameError) throw new Error(nameError);
    if (!Number.isFinite(overTempC) || overTempC < NTC.minTemp || overTempC > NTC.maxTemp) throw new Error(`超温门限范围为 ${NTC.minTemp}–${NTC.maxTemp} °C。`);
    if (!Number.isInteger(ntcSupplyMv) || ntcSupplyMv < NTC.minSupply || ntcSupplyMv > NTC.maxSupply) throw new Error(`NTC 供电范围为 ${NTC.minSupply}–${NTC.maxSupply} mV。`);
    const owners = new Map();
    const ids = new Set();
    for (const group of config.groups) {
      if (!group.id || ids.has(group.id)) throw new Error('分组 ID 不能为空且不能重复。');
      ids.add(group.id);
      if (group.outputs.length === 0) throw new Error(`分组 ${group.id} 至少需要一个输出。`);
      for (const id of group.outputs) {
        if (owners.has(id)) throw new Error(`${id} 被分配到了多个分组。`);
        owners.set(id, group.id);
      }
      if (group.tachOutput != null && !group.outputs.includes(group.tachOutput)) throw new Error(`分组 ${group.id} 的测速输入必须属于该组。`);
      if (group.curve.length < 2 || group.curve.length > MAX_CURVE_POINTS) throw new Error(`分组 ${group.id} 需要 2–16 个曲线节点。`);
      let previous = -Infinity;
      for (const [temperature, duty] of group.curve) {
        const deviceTemperature = Math.fround(temperature);
        if (!Number.isFinite(temperature) || temperature < NTC.minTemp || temperature > NTC.maxTemp || deviceTemperature <= previous) throw new Error(`${group.id} 的曲线温度必须在 ${NTC.minTemp}–${NTC.maxTemp} °C 内严格递增。`);
        if (!Number.isFinite(duty) || duty < 0 || duty > 100) throw new Error(`${group.id} 的占空比需在 0–100% 之间。`);
        previous = deviceTemperature;
      }
    }
    for (const output of config.outputs) {
      if (!owners.has(output.id)) throw new Error(`${output.id} 尚未分配到分组。`);
      if (!['two_wire','four_wire','independent_pwm'].includes(output.mode)) throw new Error(`${output.id} 的接线模式无效。`);
      if (!Number.isInteger(output.frequencyHz) || output.frequencyHz < 1 || output.frequencyHz > 40000) throw new Error(`${output.id} 的频率需为 1–40000 Hz。`);
      if (!Number.isFinite(output.minStartPercent) || output.minStartPercent < 0 || output.minStartPercent > 100) throw new Error(`${output.id} 的启动占空比需为 0–100%。`);
      if (!Number.isInteger(output.ppr) || output.ppr < 1 || output.ppr > 16) throw new Error(`${output.id} 的 PPR 需为 1–16。`);
    }
    for (const group of config.groups) {
      const frequencies = new Set(group.outputs.map(id => config.outputs.find(output => output.id === id)?.frequencyHz));
      if (frequencies.size > 1) throw new Error(`分组 ${group.id} 内的 PWM 频率必须一致。`);
    }
    const snapshot = { schemaVersion: 1, deviceName: name, overTempC, ntcSupplyMv,
      outputs: config.outputs.map(({ id, mode, frequencyHz, minStartPercent, ppr }) => ({ id, mode, frequencyHz, minStartPercent, ppr })),
      groups: config.groups.map(group => ({ id: group.id, outputs: [...group.outputs], tachOutput: group.tachOutput, curve: group.curve.map(point => [...point]) })) };
    const byteLength = new TextEncoder().encode(JSON.stringify(snapshot)).length;
    if (byteLength > 4096) throw new Error('配置 JSON 超过 CONFIG 特征的 4096 字节上限。');
    return { config: snapshot, regrouped };
  }

  async function updateConfig(task, report = true) {
    if (!state.connected || state.configBusy || state.authPending) return;
    const connection = state.connected;
    const active = () => state.connected === connection;
    state.configBusy = true;
    updateConfigAvailability();
    updateNetworkAvailability();
    try { await task(active); }
    catch (error) { if (report && active()) showError(error.message); }
    finally {
      state.configBusy = false;
      updateConfigAvailability();
      updateNetworkAvailability();
      if (state.connected && !active()) void readConfig(false);
    }
  }

  function renameDevice() {
    clearError();
    return updateConfig(async active => {
      const name = document.getElementById('device-name').value.trim();
      const nameError = deviceNameError(name);
      if (nameError) throw new Error(nameError);
      await nativeRequest('rename', { name });
      if (!active()) return;
      state.savedConfig.deviceName = name;
      state.config.deviceName = name;
      document.getElementById('connected-device-name').textContent = name;
      showToast('设备名称已更新');
    });
  }

  async function confirmOutputSettings(active, output) {
    const expected = outputSignature(output);
    for (let attempt = 0; attempt < 3 && active(); attempt++) {
      if (attempt) await new Promise(resolve => setTimeout(resolve, 150));
      if (!active()) return;
      const applied = await nativeRequest('readConfig');
      if (!active()) return;
      const actual = applied?.outputs?.find(item => item.id === output.id);
      if (actual && outputSignature(actual) === expected) return;
    }
    if (active()) throw new Error('设备尚未确认接口设置，请重新读取配置后重试。');
  }

  function saveConfig(section) {
    clearError();
    const outputId = state.outputId;
    return updateConfig(async active => {
      if (!state.savedConfig) throw new Error('请先读取设备配置，再保存修改。');
      const { config, regrouped } = collectConfig(section, outputId);
      const frequencyChanged = section === 'outputs' && config.outputs.some((output, index) =>
        output.frequencyHz !== state.savedConfig.outputs[index].frequencyHz);
      await nativeRequest('saveConfig', { config });
      if (!active()) return;
      let setupRecordSaved = true;
      if (section === 'outputs') {
        const output = config.outputs.find(item => item.id === outputId);
        const setup = { ...state.outputSetup, [outputId]: outputSignature(output) };
        // 修改频率后固件会自动重启。提前记录已获 GATT 回执的设置，重连后仍需匹配实际配置。
        const setupStored = nativeRequest('saveOutputSetup', { deviceId: state.connected.id, outputs: setup })
          .then(() => true, () => false);
        await confirmOutputSettings(active, output);
        if (!active()) return;
        const wasConfigured = configuredOutputs().some(item => item.id === outputId);
        state.savedConfig = config;
        state.outputSetup = setup;
        if (regrouped || !wasConfigured) resetCurveEditor();
        setupRecordSaved = await setupStored;
        if (!active()) return;
      } else {
        state.savedConfig = config;
        if (section === 'curves') resetCurveEditor();
      }
      const messages = [section === 'outputs' ? '设备已确认接口设置。' : '设备已接受配置，正在保存。'];
      if (regrouped) messages.push('该接口已按频率单独分组。');
      if (frequencyChanged) messages.push('设备会重启以应用新频率。');
      const message = messages.join('');
      showToast(setupRecordSaved ? message : `${message} 手机未能保存接口确认记录。`);
    });
  }

  function readConfig(manual) {
    if (manual) clearError();
    return updateConfig(async active => {
      const config = await nativeRequest('readConfig');
      if (!active()) return;
      if (!config || config.schemaVersion !== 1 || !Array.isArray(config.outputs) || !Array.isArray(config.groups)) throw new Error('设备返回的配置格式或版本无效。');
      let setup;
      try { setup = await nativeRequest('loadOutputSetup', { deviceId: state.connected.id }); }
      catch (_) { /* 仍可显示接线参数已经改动的旧配置。 */ }
      if (!active()) return;
      state.outputSetup = setup?.outputs || state.outputSetup;
      state.savedConfig = config;
      applyDraft(config);
      if (manual) showToast('已读取设备配置');
    }, manual);
  }

  function applyDraft(config) {
    state.config = { ...config, outputs: config.outputs.map(output => ({ ...output })) };
    renderConfig();
  }

  async function waitForStatus(connection, accept) {
    const deadline = Date.now() + 12000;
    do {
      if (state.connected !== connection) throw new Error('蓝牙已断开，请重新连接。');
      await nativeRequest('readStatus');
      if (state.connected !== connection) throw new Error('蓝牙已断开，请重新连接。');
      const result = accept(state.status || undefined);
      if (result) return result;
      await new Promise(resolve => setTimeout(resolve, 400));
    } while (Date.now() < deadline);
    throw new Error('设备未确认操作，请检查设备状态后重试。');
  }

  async function setWifiHotspot(enabled) {
    const wifi = hotspotState();
    if (!wifi || wifi.enabled === enabled || state.wifiBusy || state.authPending) {
      updateNetworkAvailability();
      return;
    }
    clearError();
    const connection = state.connected;
    state.wifiBusy = true;
    updateNetworkAvailability();
    try {
      await nativeRequest('setWifiHotspot', { enabled });
      await waitForStatus(connection, status => {
        const wifi = status?.wifi;
        if (wifi?.enabled !== enabled) return false;
        if (wifi.error) throw new Error(hotspotError(enabled));
        return wifi.apActive === enabled;
      });
      showToast(enabled ? '设备热点已开启' : '设备热点已关闭');
    } catch (error) { showError(error.message); }
    finally { state.wifiBusy = false; updateNetworkAvailability(); }
  }

  function setSelectedFile(file) {
    state.file = null;
    document.getElementById('firmware-file').value = '';
    if (!file) return updateNetworkAvailability();
    if (!file.name.toLowerCase().endsWith('.bin')) { showOtaResult('请选择 .bin 固件镜像。', true); return updateNetworkAvailability(); }
    if (file.size <= 0 || file.size > 1966080) { showOtaResult('固件大小需大于 0 且不超过 1,966,080 字节（1.875 MiB）。', true); return updateNetworkAvailability(); }
    state.file = file;
    document.getElementById('firmware-name').textContent = file.name;
    document.getElementById('firmware-size').textContent = `${(file.size / 1024).toFixed(1)} KiB · 仅在本机处理`;
    document.getElementById('ota-result').hidden = true;
    updateNetworkAvailability();
  }

  function showOtaResult(message, isError = false) {
    const result = document.getElementById('ota-result');
    result.textContent = message;
    result.classList.toggle('error', isError);
    result.hidden = false;
  }

  function toBase64(buffer) {
    const bytes = new Uint8Array(buffer);
    let binary = '';
    const chunk = 0x8000;
    for (let offset = 0; offset < bytes.length; offset += chunk) binary += String.fromCharCode(...bytes.subarray(offset, offset + chunk));
    return btoa(binary);
  }

  async function authorizeAndUpload() {
    if (state.authPending || state.wifiBusy || state.configBusy) return;
    clearError();
    const file = state.file;
    const connection = state.connected;
    const ipv4 = wifiEndpoint();
    if (!file || file.size <= 0 || file.size > 1966080 || !file.name.toLowerCase().endsWith('.bin')) return showOtaResult('请先选择有效的 .bin 固件文件（最大 1,966,080 字节）。', true);
    if (!connection) return showOtaResult('请先通过蓝牙配对并连接设备。', true);
    if (!ipv4) return showOtaResult('请先开启设备热点，并在手机的 Wi-Fi 设置中连接。', true);
    state.authPending = true;
    updateConfigAvailability();
    updateNetworkAvailability();
    document.getElementById('ota-result').hidden = true;
    document.getElementById('ota-progress-wrap').hidden = false;
    document.getElementById('ota-progress').value = 0;
    document.getElementById('ota-progress-value').textContent = '0%';
    document.getElementById('ota-progress-label').textContent = '准备申请上传授权';
    let stage = '读取固件文件';
    logOtaStage('开始升级');
    try {
      const base64 = toBase64(await file.arrayBuffer());
      if (state.connected !== connection) throw new Error('蓝牙已断开，请重新连接。');
      stage = '申请设备授权';
      if (wifiEndpoint() !== ipv4) throw new Error('设备热点状态已变化，请检查连接后重试。');
      const previousToken = state.status?.ota?.uploadToken;
      await nativeRequest('authorizeOTA');
      logOtaStage('设备已接受授权请求');
      stage = '读取授权状态';
      if (state.connected !== connection) throw new Error('蓝牙已断开，请重新连接。');
      const freshToken = status => {
        if (wifiEndpoint() !== ipv4) throw new Error('设备热点状态已变化，请检查连接后重试。');
        const candidate = status?.ota?.uploadToken;
        return typeof candidate === 'string' && candidate && candidate !== previousToken && candidate;
      };
      const token = freshToken(state.status) || await waitForStatus(connection, freshToken);
      logOtaStage('取得本次授权，开始热点上传');
      stage = '热点上传';
      document.getElementById('ota-progress-label').textContent = '正在通过 Wi-Fi 上传';
      const result = await nativeRequest('uploadFirmware', { ipv4, fileName: file.name, base64, token });
      logOtaStage('收到上传成功回执');
      state.file = null;
      document.getElementById('firmware-file').value = '';
      document.getElementById('firmware-name').textContent = '选择固件文件';
      document.getElementById('firmware-size').textContent = '仅支持 .bin 文件，不会上传到公网';
      showOtaResult(result?.message || '设备已接收固件并将重启。请重新连接，核对固件版本。');
      document.getElementById('ota-progress').value = 100;
      document.getElementById('ota-progress-value').textContent = '100%';
      document.getElementById('ota-progress-label').textContent = '上传完成';
    } catch (error) {
      document.getElementById('ota-progress-label').textContent = '升级未完成';
      logOtaStage(`${stage}失败`);
      const message = error.message === 'OTA_AUTH_REQUIRED' ? 'OTA 授权已失效，请重新申请后上传。' : error.message;
      showOtaResult(`${message} 可在设置 → 诊断日志中查看和导出记录。`, true);
    } finally {
      state.authPending = false;
      updateConfigAvailability();
      updateNetworkAvailability();
    }
  }

  function logOtaStage(message) {
    state.otaAppLogs.push(`${new Date().toISOString()} OTA ${message}`);
    if (state.otaAppLogs.length > 50) state.otaAppLogs.shift();
  }

  async function loadLogs() {
    if (state.logsBusy) return;
    const status = document.getElementById('logs-status');
    const output = document.getElementById('logs-text');
    const refresh = document.getElementById('refresh-logs');
    const exportButton = document.getElementById('export-logs');
    state.logsBusy = refresh.disabled = exportButton.disabled = true;
    status.textContent = '正在读取日志…';
    let nativeText = '';
    let errorMessage = '';
    try {
      const result = await nativeRequest('loadAppLogs');
      if (typeof result?.text === 'string') nativeText = result.text;
    } catch (error) { errorMessage = error.message; }
    state.logsText = [nativeText.trim(), state.otaAppLogs.join('\n')].filter(Boolean).join('\n\n');
    output.textContent = state.logsText;
    output.hidden = !state.logsText;
    status.textContent = errorMessage || (state.logsText ? '' : '暂无日志');
    state.logsBusy = refresh.disabled = false;
    exportButton.disabled = !state.logsText;
  }

  async function exportLogs() {
    if (!state.logsText || state.logsBusy) return;
    const button = document.getElementById('export-logs');
    button.disabled = true;
    try { await nativeRequest('exportAppLogs', { text: state.logsText }); }
    catch (error) { showError(error.message); }
    finally { button.disabled = !state.logsText; }
  }

  async function disconnect() {
    try { await nativeRequest('disconnect'); }
    catch (error) { showError(error.message); }
  }

  document.getElementById('scan-button').addEventListener('click', async () => {
    clearError(); state.scanStarted = true; state.devices.clear(); renderDevices();
    try {
      await nativeRequest('scan');
      setTimeout(() => { if (!state.connected) nativeRequest('stopScan').catch(() => {}); }, 12000);
    } catch (error) { showError(error.message); }
  });
  document.getElementById('disconnect-button').addEventListener('click', disconnect);
  document.getElementById('read-config-button').addEventListener('click', () => readConfig(true));
  document.getElementById('save-config-button').addEventListener('click', () => saveConfig('ntc'));
  document.getElementById('rename-button').addEventListener('click', renameDevice);
  document.getElementById('save-config-button-bottom').addEventListener('click', () => saveConfig('outputs'));
  document.getElementById('save-curves-button').addEventListener('click', () => saveConfig('curves'));
  document.getElementById('add-group-button').addEventListener('click', () => {
    const id = nextGroupId([...state.savedConfig.groups, ...state.curveGroups], 'group');
    state.curveGroups.push({ id, outputs: [], tachOutput: null, curve: [[25, 0], [60, 100]] });
    renderGroups();
  });
  document.getElementById('wifi-toggle').addEventListener('change', event => setWifiHotspot(event.currentTarget.checked));
  document.getElementById('refresh-logs').addEventListener('click', loadLogs);
  document.getElementById('export-logs').addEventListener('click', exportLogs);
  document.getElementById('firmware-file').addEventListener('change', event => setSelectedFile(event.target.files?.[0] || null));
  document.getElementById('ota-button').addEventListener('click', authorizeAndUpload);

  document.getElementById('home-link').addEventListener('click', event => {
    event.preventDefault();
    showView(HOME_VIEW, { focus: true });
  });
  for (const button of document.querySelectorAll('[data-open-detail]')) {
    const parentView = button.closest('.view').id.slice('view-'.length);
    button.addEventListener('click', () => openDetail(button, parentView, button.dataset.openDetail));
  }
  for (const button of document.querySelectorAll('[data-detail-back]')) button.addEventListener('click', back);
  for (const button of document.querySelectorAll('[data-port-target]')) {
    button.addEventListener('click', () => {
      const port = button.dataset.portTarget;
      if (port === 'ntc') openDetail(button, 'control', 'ntc');
      else if (OUTPUTS.some(output => output.id === port)) openDetail(button, 'control', 'outputs', port);
    });
  }

  for (const tab of document.querySelectorAll('.tab')) {
    tab.addEventListener('click', () => showView(tab.dataset.view));
    tab.addEventListener('keydown', event => {
      if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
      event.preventDefault();
      const step = event.key === 'ArrowRight' ? 1 : VIEWS.length - 1;
      showView(VIEWS[(VIEWS.indexOf(state.view) + step) % VIEWS.length], { focus: true });
    });
  }

  state.bridgeAvailable = !!(window.AndroidBridge?.invoke || window.webkit?.messageHandlers?.thermo);
  window.thermoNativeResult = onNativeResult;
  window.thermoNativeEvent = onNativeEvent;
  // 底部导航的页面内接口：返回 false 表示已经在“设备”首页，原生壳可以据此把返回键交还系统。
  window.thermoTabs = Object.freeze({
    show: name => showView(name),
    current: () => state.view,
    back
  });
  window.thermoBridge = Object.freeze({
    available: state.bridgeAvailable,
    platform: window.AndroidBridge ? 'android' : (window.webkit?.messageHandlers?.thermo ? 'ios' : 'browser'),
    protocol: UUIDS,
    on(name, handler) { if (!state.listeners.has(name)) state.listeners.set(name, new Set()); state.listeners.get(name).add(handler); return () => state.listeners.get(name)?.delete(handler); },
    scan: () => nativeRequest('scan'),
    stopScan: () => nativeRequest('stopScan'),
    connect: id => nativeRequest('connect', { id }),
    disconnect: () => nativeRequest('disconnect'),
    readConfig: () => nativeRequest('readConfig'),
    saveConfig: config => nativeRequest('saveConfig', { config }),
    setWifiHotspot: enabled => nativeRequest('setWifiHotspot', { enabled }),
    rename: name => nativeRequest('rename', { name }),
    authorizeOTA: () => nativeRequest('authorizeOTA'),
    uploadFirmware: (ipv4, fileName, base64, token) => nativeRequest('uploadFirmware', { ipv4, fileName, base64, token })
  });

  if (!state.bridgeAvailable) {
    const notice = document.getElementById('bridge-notice');
    notice.textContent = '浏览器预览：蓝牙连接、配置保存、热点控制与固件升级仅在手机应用中可用。';
    notice.hidden = false;
    document.getElementById('scan-button').disabled = true;
    document.getElementById('device-list').hidden = true;
  }
  renderConfig(); renderStatus(null); renderDevices(); setConnection(false, '未连接');
  showView(state.view); applySafeAreaFallback();
})();
