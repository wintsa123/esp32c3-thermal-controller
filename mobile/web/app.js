(() => {
  'use strict';

  const UUIDS = {
    service: 'a34f0000-7b8c-4d1a-9e22-6f83e0d10000',
    config: 'a34f0001-7b8c-4d1a-9e22-6f83e0d10000',
    wifi: 'a34f0002-7b8c-4d1a-9e22-6f83e0d10000',
    status: 'a34f0003-7b8c-4d1a-9e22-6f83e0d10000',
    control: 'a34f0004-7b8c-4d1a-9e22-6f83e0d10000',
    ota: 'a34f0005-7b8c-4d1a-9e22-6f83e0d10000'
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
    devices: new Map(), connected: null, config: defaultConfig(), status: null,
    pending: new Map(), listeners: new Map(), nextId: 0, scanStarted: false,
    file: null, authPending: false, wifiBusy: false, wifiDesired: null, configBusy: false, savedConfig: null,
    bridgeAvailable: false, toastTimer: null, statusPollTimer: null, statusRequestPending: false,
    view: 'device', detail: null, detailOrigin: null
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
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        state.pending.delete(id);
        reject(new Error('设备响应超时，请检查连接后重试。'));
      }, action === 'uploadFirmwareBle' ? 3600000 : action === 'uploadFirmware' ? 240000
        : ['readConfig', 'saveConfig'].includes(action) ? 120000 : 20000);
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

  // 二级页面不触发写入；返回时恢复入口焦点（J4 也能从调速页跨到设置页）。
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
    const previous = document.querySelector('.detail-target.is-targeted');
    if (previous) previous.classList.remove('is-targeted');
    const output = options.output && document.getElementById(`output-${options.output}`);
    if (detail && output && detail.contains(output)) {
      output.classList.add('is-targeted');
      output.focus({ preventScroll: true });
      output.scrollIntoView({ block: 'start' });
    } else {
      detail?.focus({ preventScroll: true });
      window.scrollTo({ top: 0, behavior: 'auto' });
    }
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
    for (const id of ['save-config-button', 'save-config-button-bottom', 'save-curves-button', 'rename-button']) {
      document.getElementById(id).disabled = !ready;
    }
    document.getElementById('read-config-button').disabled = state.configBusy || state.authPending;
    document.getElementById('config-hint').textContent = state.connected && !state.savedConfig
      ? '尚未读取设备配置，请在蓝牙连接处重新读取。' : '保存将同时写入物理输出和调速曲线。';
  }

  function otaTransport() {
    return document.querySelector('[name="ota-transport"]:checked')?.value || 'wifi';
  }

  function wifiEndpoint() {
    const wifi = state.status?.wifi;
    if (window.AndroidBridge && wifi?.apActive && validIPv4(wifi.apIpv4)) return wifi.apIpv4;
    if (wifi?.connected && validIPv4(wifi.ipv4)) return wifi.ipv4;
    return null;
  }

  function updateNetworkAvailability() {
    const wifi = state.status?.wifi;
    const connected = !!state.connected;
    const switchSupported = connected && !!window.AndroidBridge && typeof wifi?.enabled === 'boolean';
    const on = switchSupported && wifi.enabled;
    const hasCredentials = on && state.wifiDesired !== false && wifi.apActive && typeof wifi.ssid === 'string' && !!wifi.ssid && /^\d{8}$/.test(wifi.password);
    const wifiSwitch = document.getElementById('wifi-toggle');
    wifiSwitch.checked = connected && (state.wifiDesired ?? !!on);
    wifiSwitch.disabled = !switchSupported || state.wifiBusy || state.authPending;
    document.getElementById('wifi-hotspot').hidden = !hasCredentials;
    document.getElementById('wifi-ap-ssid').textContent = hasCredentials ? wifi.ssid : '—';
    document.getElementById('wifi-ap-password').textContent = hasCredentials ? wifi.password : '—';
    // 尚未提供热点能力的设备仍可经路由器完成首次固件更新。
    const canSetRouter = hasCredentials || (connected && !!state.status && !switchSupported);
    document.getElementById('wifi-form').hidden = !canSetRouter;
    document.getElementById('wifi-submit').disabled = !canSetRouter || state.wifiBusy || state.authPending;
    document.getElementById('wifi-state').textContent = state.wifiBusy ? '正在处理…'
      : !connected ? '未连接设备' : !state.status ? '等待设备状态'
      : !switchSupported ? '当前仅支持路由器配网'
      : wifi.error ? '热点启动失败，可关闭后重试'
      : hasCredentials ? '热点已开启' : on ? '热点启动中' : '热点已关闭';
    document.getElementById('wifi-router-state').textContent = wifi?.connected && validIPv4(wifi.ipv4)
      ? `主板已接入路由器 · ${wifi.ipv4}` : '主板未接入路由器';

    const useBle = otaTransport() === 'ble';
    const ipv4 = wifiEndpoint();
    const ready = useBle ? state.connected?.bleOta === true : !!ipv4;
    document.getElementById('ota-button').disabled = !(connected && state.file && ready && !state.authPending && !state.wifiBusy && !state.configBusy);
    document.getElementById('ota-address').textContent = useBle ? '蓝牙传输' : (ipv4 ? `Wi-Fi · ${ipv4}` : '设备地址 —');
    document.getElementById('ota-hint').textContent = !connected ? '请先在设置页连接设备蓝牙。'
      : useBle ? (ready ? '通过蓝牙传输，不需要 Wi-Fi；升级期间请保持应用在前台。' : '当前设备固件或应用不支持蓝牙传输。')
      : ipv4 === wifi?.apIpv4 && hasCredentials ? `请先在手机系统设置连接热点 ${wifi.ssid}；如需用路由器上传，请先关闭设备热点。`
      : ipv4 ? '手机需和设备连接同一路由器，蓝牙仅用于申请上传授权。'
      : '请先让设备接入路由器，或开启设备热点。';
    for (const input of document.querySelectorAll('[name="ota-transport"], #firmware-file')) input.disabled = state.authPending;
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
      document.getElementById('wifi-ssid').value = '';
      document.getElementById('wifi-password').value = '';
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
    if (!status || status.schemaVersion !== 1) return;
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
    clearError();
    try {
      await nativeRequest('connect', { id: device.id });
    } catch (error) { showError(error.message); }
  }

  function renderConfig() {
    document.getElementById('device-name').value = state.config.deviceName || '';
    document.getElementById('over-temp').value = state.config.overTempC;
    document.getElementById('ntc-supply').value = state.config.ntcSupplyMv;
    renderOutputs(); renderGroups();
  }

  function renderOutputs() {
    const root = document.getElementById('outputs-editor');
    root.replaceChildren(...state.config.outputs.map(output => {
      const card = document.createElement('article'); card.className = 'output-card detail-target';
      card.id = `output-${output.id}`;
      card.tabIndex = -1;
      const heading = document.createElement('h4');
      heading.id = `${card.id}-title`;
      heading.textContent = OUTPUTS.find(item => item.id === output.id)?.label || output.id;
      card.setAttribute('aria-labelledby', heading.id);
      const grid = document.createElement('div'); grid.className = 'form-grid';
      const mode = selectField('负载接线', output.mode, [['two_wire','两线供电'],['four_wire','四线风扇'],['independent_pwm','独立 PWM']], value => { output.mode = value; });
      const frequency = numberField('PWM 频率（Hz）', output.frequencyHz, 1, 40000, value => { output.frequencyHz = value; });
      const start = numberField('最小启动（%）', output.minStartPercent, 0, 100, value => { output.minStartPercent = value; });
      const ppr = numberField('测速 PPR', output.ppr, 1, 16, value => { output.ppr = value; });
      grid.append(mode, frequency, start, ppr); card.append(heading, grid); return card;
    }));
  }

  function renderGroups() {
    const root = document.getElementById('groups-editor');
    root.replaceChildren(...state.config.groups.map((group, index) => {
      const card = document.createElement('article'); card.className = 'group-card';
      const top = document.createElement('div'); top.className = 'group-top';
      const groupId = textField('分组 ID', group.id, 'group-id', value => { group.id = value.trim(); });
      const remove = document.createElement('button'); remove.type = 'button'; remove.className = 'remove-group'; remove.textContent = '删除分组';
      remove.disabled = state.config.groups.length <= 1;
      remove.addEventListener('click', () => { state.config.groups.splice(index, 1); renderGroups(); });
      top.append(groupId, remove); card.append(top);
      const checkTitle = document.createElement('div'); checkTitle.className = 'curve-title'; checkTitle.textContent = '该组同步输出'; card.append(checkTitle);
      const checks = document.createElement('div'); checks.className = 'group-controls';
      for (const output of OUTPUTS) {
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

  function collectConfig(section) {
    const editingProbe = section === 'ntc';
    const config = { ...state.savedConfig, ...(editingProbe ? {
      deviceName: document.getElementById('device-name').value.trim(),
      overTempC: document.getElementById('over-temp').valueAsNumber,
      ntcSupplyMv: document.getElementById('ntc-supply').valueAsNumber
    } : { outputs: state.config.outputs, groups: state.config.groups }) };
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
    return snapshot;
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

  function saveConfig(section) {
    clearError();
    return updateConfig(async active => {
      if (!state.savedConfig) throw new Error('请先读取设备配置，再保存修改。');
      const config = collectConfig(section);
      await nativeRequest('saveConfig', { config });
      if (!active()) return;
      state.savedConfig = config;
      document.getElementById('connected-device-name').textContent = config.deviceName;
      showToast('设备已接受配置，正在保存。');
    });
  }

  function readConfig(manual) {
    if (manual) clearError();
    return updateConfig(async active => {
      const config = await nativeRequest('readConfig');
      if (!active()) return;
      if (!config || config.schemaVersion !== 1 || !Array.isArray(config.outputs) || !Array.isArray(config.groups)) throw new Error('设备返回的配置格式或版本无效。');
      applyDraft(config);
      state.savedConfig = config;
      if (manual) showToast('已读取设备配置');
    }, manual);
  }

  function applyDraft(config) {
    state.config = { ...config, outputs: config.outputs.map(output => ({ ...output })), groups: config.groups.map(group => ({ ...group, outputs: [...group.outputs], curve: group.curve.map(point => [...point]) })) };
    renderConfig();
  }

  // ACTION 写入确认只表示设备已收命令；以之后的 STATUS 读取确认真正启停。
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
    if (!state.connected || state.wifiBusy || state.authPending) return;
    clearError();
    const connection = state.connected;
    state.wifiBusy = true;
    state.wifiDesired = enabled;
    updateNetworkAvailability();
    try {
      await nativeRequest('setWifiHotspot', { enabled });
      await waitForStatus(connection, ({ wifi } = {}) => {
        if (wifi?.error && enabled) throw new Error('设备热点未能启动，请关闭后重试。');
        return wifi?.enabled === enabled && wifi.apActive === enabled &&
          (!enabled || (wifi.ssid && /^\d{8}$/.test(wifi.password)));
      });
      showToast(enabled ? '设备热点已开启' : '设备热点已关闭');
    } catch (error) { showError(error.message); }
    finally { state.wifiBusy = false; state.wifiDesired = null; updateNetworkAvailability(); }
  }

  async function sendWifi(event) {
    event.preventDefault();
    if (document.getElementById('wifi-submit').disabled) return;
    clearError();
    const ssidInput = document.getElementById('wifi-ssid');
    const passwordInput = document.getElementById('wifi-password');
    state.wifiBusy = true;
    updateNetworkAvailability();
    try {
      await requestWifi(ssidInput.value, passwordInput.value);
      showToast('路由器信息已发送，等待设备接入 Wi-Fi');
    } catch (error) { showError(error.message); }
    finally { passwordInput.value = ''; state.wifiBusy = false; updateNetworkAvailability(); }
  }

  async function requestWifi(ssid, password) {
    const encoder = new TextEncoder();
    if (!ssid.trim()) throw new Error('Wi-Fi 名称不能为空。');
    if (encoder.encode(ssid).length > 32) throw new Error('Wi-Fi 名称最多 32 个 UTF-8 字节。');
    const payload = { ssid, password };
    try {
      if (encoder.encode(JSON.stringify(payload)).length > 256) throw new Error('Wi-Fi 凭据 JSON 不能超过 256 字节。');
      await nativeRequest('sendWifi', payload);
    } finally { payload.password = ''; }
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
    const useBle = otaTransport() === 'ble';
    const ipv4 = wifiEndpoint();
    if (!file || file.size <= 0 || file.size > 1966080 || !file.name.toLowerCase().endsWith('.bin')) return showOtaResult('请先选择有效的 .bin 固件文件（最大 1,966,080 字节）。', true);
    if (!connection) return showOtaResult('请先通过蓝牙配对并连接设备。', true);
    if (useBle && connection.bleOta !== true) return showOtaResult('当前不支持蓝牙传输，请改用 Wi-Fi 或先升级设备。', true);
    if (!useBle && !ipv4) return showOtaResult('设备尚未提供 Wi-Fi 上传地址。', true);
    state.authPending = true;
    updateConfigAvailability();
    updateNetworkAvailability();
    document.getElementById('ota-result').hidden = true;
    document.getElementById('ota-progress-wrap').hidden = false;
    document.getElementById('ota-progress').value = 0;
    document.getElementById('ota-progress-value').textContent = '0%';
    document.getElementById('ota-progress-label').textContent = useBle ? '准备通过蓝牙传输' : '准备申请上传授权';
    try {
      const base64 = toBase64(await file.arrayBuffer());
      if (state.connected !== connection) throw new Error('蓝牙已断开，请重新连接。');
      let result;
      if (useBle) {
        result = await nativeRequest('uploadFirmwareBle', { fileName: file.name, base64 });
      } else {
        const previousToken = state.status?.ota?.uploadToken;
        await nativeRequest('authorizeOTA');
        const token = await waitForStatus(connection, status => {
          const candidate = status?.ota?.uploadToken;
          return typeof candidate === 'string' && candidate && candidate !== previousToken && candidate;
        });
        if (wifiEndpoint() !== ipv4) throw new Error('设备地址已变化，请重新申请授权。');
        document.getElementById('ota-progress-label').textContent = '正在通过 Wi-Fi 上传';
        result = await nativeRequest('uploadFirmware', { ipv4, fileName: file.name, base64, token });
      }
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
      showOtaResult(error.message === 'OTA_AUTH_REQUIRED' ? 'OTA 授权已失效，请重新申请后上传。' : error.message, true);
    } finally {
      state.authPending = false;
      updateConfigAvailability();
      updateNetworkAvailability();
    }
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
  document.getElementById('save-config-button-bottom').addEventListener('click', () => saveConfig('control'));
  document.getElementById('save-curves-button').addEventListener('click', () => saveConfig('control'));
  document.getElementById('add-group-button').addEventListener('click', () => {
    let n = state.config.groups.length + 1;
    while (state.config.groups.some(group => group.id === `group_${n}`)) n++;
    state.config.groups.push({ id: `group_${n}`, outputs: [], tachOutput: null, curve: [[25, 0], [60, 100]] }); renderGroups();
  });
  document.getElementById('wifi-form').addEventListener('submit', sendWifi);
  document.getElementById('wifi-toggle').addEventListener('change', event => setWifiHotspot(event.currentTarget.checked));
  for (const choice of document.querySelectorAll('[name="ota-transport"]')) choice.addEventListener('change', updateNetworkAvailability);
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
      if (port === 'ntc') openDetail(button, 'settings', 'ntc');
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
    sendWifi: requestWifi,
    setWifiHotspot: enabled => nativeRequest('setWifiHotspot', { enabled }),
    rename: name => nativeRequest('rename', { name }),
    authorizeOTA: () => nativeRequest('authorizeOTA'),
    uploadFirmware: (ipv4, fileName, base64, token) => nativeRequest('uploadFirmware', { ipv4, fileName, base64, token }),
    uploadFirmwareBle: (fileName, base64) => nativeRequest('uploadFirmwareBle', { fileName, base64 })
  });

  if (!state.bridgeAvailable) {
    const notice = document.getElementById('bridge-notice');
    notice.textContent = '浏览器预览：蓝牙连接、配置保存、配网与固件升级仅在手机应用中可用。';
    notice.hidden = false;
    document.getElementById('scan-button').disabled = true;
    document.getElementById('device-list').hidden = true;
  }
  renderConfig(); renderStatus(null); renderDevices(); setConnection(false, '未连接');
  showView(state.view); applySafeAreaFallback();
})();
