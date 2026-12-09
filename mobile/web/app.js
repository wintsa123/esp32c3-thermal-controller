(() => {
  'use strict';

  const UUIDS = {
    service: 'a34f0000-7b8c-4d1a-9e22-6f83e0d10000',
    config: 'a34f0001-7b8c-4d1a-9e22-6f83e0d10000',
    wifi: 'a34f0002-7b8c-4d1a-9e22-6f83e0d10000',
    status: 'a34f0003-7b8c-4d1a-9e22-6f83e0d10000',
    control: 'a34f0004-7b8c-4d1a-9e22-6f83e0d10000'
  };
  const OUTPUTS = [
    { id: 'fan_a', label: '风扇 A', mode: 'four_wire', frequencyHz: 25000, minStartPercent: 25, ppr: 2 },
    { id: 'fan_b', label: '风扇 B', mode: 'four_wire', frequencyHz: 25000, minStartPercent: 25, ppr: 2 },
    { id: 'pump', label: '水泵', mode: 'four_wire', frequencyHz: 25000, minStartPercent: 30, ppr: 2 }
  ];
  const FAULT_LABELS = { ntc_short: '探头短路', ntc_open: '探头断线', adc_error: 'ADC 读取失败', over_temperature: '温度过高' };
  const state = {
    devices: new Map(), connected: null, config: defaultConfig(), status: null,
    pending: new Map(), listeners: new Map(), nextId: 0, scanTimer: null,
    file: null, uploadToken: null, authPending: false, authWaiter: null,
    bridgeAvailable: false, toastTimer: null, statusPollTimer: null, statusRequestPending: false
  };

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
        reject(new Error('设备响应超时，请检查蓝牙连接后重试。'));
      }, ['uploadFirmware', 'saveConfig', 'readConfig', 'readStatus', 'sendWifi', 'rename', 'authorizeOTA'].includes(action) ? 120000 : 20000);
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
  function setConnection(connected, label) {
    const pill = document.getElementById('connection-pill');
    pill.classList.toggle('connected', connected);
    pill.classList.remove('scanning');
    document.getElementById('connection-label').textContent = label;
    document.getElementById('disconnect-button').disabled = !connected;
    document.getElementById('save-config-button').disabled = !connected;
    document.getElementById('save-config-button-bottom').disabled = !connected;
    document.getElementById('rename-button').disabled = !connected;
    document.getElementById('wifi-submit').disabled = !connected;
    updateOtaAvailability();
  }

  function updateOtaAvailability() {
    const ipv4 = state.status?.wifi?.ipv4;
    const wifiReady = state.status?.wifi?.connected && validIPv4(ipv4);
    document.getElementById('ota-button').disabled = !(state.connected && state.file && wifiReady && !state.authPending);
    document.getElementById('ota-address').textContent = wifiReady ? ipv4 : '设备地址 —';
    document.getElementById('wifi-state').textContent = wifiReady ? `已连接 · ${ipv4}` : (state.connected ? '等待设备联网' : '未连接设备');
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
    } else if (name === 'disconnected') {
      clearInterval(state.statusPollTimer);
      state.statusPollTimer = null;
      state.statusRequestPending = false;
      state.connected = null;
      state.status = null;
      state.uploadToken = null;
      document.getElementById('connected-device').hidden = true;
      document.getElementById('device-list').hidden = false;
      setConnection(false, '未连接');
      renderStatus(null);
    } else if (name === 'status') {
      applyStatus(value);
    } else if (name === 'otaProgress') {
      const percent = Math.max(0, Math.min(100, Number(value?.progressPercent) || 0));
      document.getElementById('ota-progress-wrap').hidden = false;
      document.getElementById('ota-progress').value = percent;
      document.getElementById('ota-progress-value').textContent = `${Math.round(percent)}%`;
      document.getElementById('ota-progress-label').textContent = value?.state || '正在上传';
    } else if (name === 'error') {
      showError(value?.message || '设备通信出现问题，请重试。');
    }
    emit(name, value);
  }

  function startStatusPolling() {
    clearInterval(state.statusPollTimer);
    const poll = async () => {
      if (!state.connected || state.statusRequestPending) return;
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
    if (typeof status.ota?.uploadToken === 'string' && status.ota.uploadToken.length > 0) {
      state.uploadToken = status.ota.uploadToken;
      if (state.authWaiter) {
        clearTimeout(state.authWaiter.timer);
        state.authWaiter.resolve(state.uploadToken);
        state.authWaiter = null;
      }
    }
    renderStatus(status);
    updateOtaAvailability();
  }

  function renderStatus(status) {
    const temperature = status?.temperatureC;
    document.getElementById('temperature-value').textContent = Number.isFinite(temperature) ? Number(temperature).toFixed(1) : '—';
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
    if (status?.ota && !state.authPending && status.ota.state && status.ota.state !== 'idle') {
      const progress = Math.max(0, Math.min(100, Number(status.ota.progressPercent) || 0));
      document.getElementById('ota-progress-wrap').hidden = false;
      document.getElementById('ota-progress').value = progress;
      document.getElementById('ota-progress-value').textContent = `${Math.round(progress)}%`;
      document.getElementById('ota-progress-label').textContent = String(status.ota.state);
    }
    if (status?.ota?.error) showOtaResult(`设备 OTA 错误：${String(status.ota.error)}`, true);
  }

  function renderDevices() {
    const list = document.getElementById('device-list');
    if (!state.devices.size) {
      list.innerHTML = '<p class="muted empty-state">未发现设备，请确认温控器已通电并处于蓝牙范围内。</p>';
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
      const card = document.createElement('article'); card.className = 'output-card';
      const heading = document.createElement('h4'); heading.textContent = OUTPUTS.find(item => item.id === output.id)?.label || output.id;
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
          renderGroups();
        });
        const text = document.createElement('span'); text.textContent = output.label;
        label.append(input, text); checks.append(label);
      }
      card.append(checks);
      const tach = selectField('测速输入', group.tachOutput || '', [['','不使用测速'], ...group.outputs.map(id => [id, OUTPUTS.find(item => item.id === id)?.label || id])], value => { group.tachOutput = value || null; });
      card.append(tach);
      const title = document.createElement('div'); title.className = 'curve-title'; title.textContent = `温度 / 占空比节点（${group.curve.length} / 16）`; card.append(title);
      group.curve.forEach((point, pointIndex) => {
        const row = document.createElement('div'); row.className = 'curve-row';
        const temp = numberField('温度 °C', point[0], -40, 150, value => { point[0] = value; });
        const duty = numberField('占空比 %', point[1], 0, 100, value => { point[1] = value; });
        const del = document.createElement('button'); del.type = 'button'; del.textContent = '删除'; del.disabled = group.curve.length <= 2;
        del.addEventListener('click', () => { group.curve.splice(pointIndex, 1); renderGroups(); });
        row.append(temp, duty, del); card.append(row);
      });
      const actions = document.createElement('div'); actions.className = 'curve-actions';
      const note = document.createElement('span'); note.className = 'muted'; note.textContent = '温度必须严格递增';
      const add = document.createElement('button'); add.type = 'button'; add.className = 'button button-secondary button-small'; add.textContent = '添加节点'; add.disabled = group.curve.length >= 16;
      add.addEventListener('click', () => { const last = group.curve.at(-1); group.curve.push([Math.min(150, Number(last[0]) + 5), Number(last[1])]); renderGroups(); });
      actions.append(note, add); card.append(actions); return card;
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
    input.addEventListener('input', () => { if (input.value !== '') onChange(Number(input.value)); }); label.append(input); return label;
  }

  function selectField(labelText, value, options, onChange) {
    const label = document.createElement('label'); label.textContent = labelText;
    const select = document.createElement('select');
    options.forEach(([key, text]) => { const option = document.createElement('option'); option.value = key; option.textContent = text; option.selected = key === value; select.append(option); });
    select.addEventListener('change', () => onChange(select.value)); label.append(select); return label;
  }

  function collectConfig() {
    const name = document.getElementById('device-name').value.trim();
    const nameError = deviceNameError(name);
    if (nameError) throw new Error(nameError);
    const overTempC = Number(document.getElementById('over-temp').value);
    const ntcSupplyMv = Number(document.getElementById('ntc-supply').value);
    if (!Number.isFinite(overTempC) || overTempC < -40 || overTempC > 150) throw new Error('超温门限范围为 -40 至 150 °C。');
    if (!Number.isInteger(ntcSupplyMv) || ntcSupplyMv < 1 || ntcSupplyMv > 5000) throw new Error('NTC 供电范围为 1–5000 mV。');
    const owners = new Map();
    const ids = new Set();
    for (const group of state.config.groups) {
      if (!group.id || ids.has(group.id)) throw new Error('分组 ID 不能为空且不能重复。');
      ids.add(group.id);
      if (group.outputs.length === 0) throw new Error(`分组 ${group.id} 至少需要一个输出。`);
      for (const id of group.outputs) {
        if (owners.has(id)) throw new Error(`${id} 被分配到了多个分组。`);
        owners.set(id, group.id);
      }
      if (group.tachOutput != null && !group.outputs.includes(group.tachOutput)) throw new Error(`分组 ${group.id} 的测速输入必须属于该组。`);
      if (group.curve.length < 2 || group.curve.length > 16) throw new Error(`分组 ${group.id} 需要 2–16 个曲线节点。`);
      let previous = -Infinity;
      for (const [temperature, duty] of group.curve) {
        if (!Number.isFinite(temperature) || temperature < -40 || temperature > 150 || temperature <= previous) throw new Error(`${group.id} 的曲线温度必须在 -40–150 °C 内严格递增。`);
        if (!Number.isFinite(duty) || duty < 0 || duty > 100) throw new Error(`${group.id} 的占空比需在 0–100% 之间。`);
        previous = temperature;
      }
    }
    for (const output of state.config.outputs) {
      if (!owners.has(output.id)) throw new Error(`${output.id} 尚未分配到分组。`);
      if (!['two_wire','four_wire','independent_pwm'].includes(output.mode)) throw new Error(`${output.id} 的接线模式无效。`);
      if (!Number.isInteger(output.frequencyHz) || output.frequencyHz < 1 || output.frequencyHz > 40000) throw new Error(`${output.id} 的频率需为 1–40000 Hz。`);
      if (!Number.isFinite(output.minStartPercent) || output.minStartPercent < 0 || output.minStartPercent > 100) throw new Error(`${output.id} 的启动占空比需为 0–100%。`);
      if (!Number.isInteger(output.ppr) || output.ppr < 1 || output.ppr > 16) throw new Error(`${output.id} 的 PPR 需为 1–16。`);
    }
    for (const group of state.config.groups) {
      const frequencies = new Set(group.outputs.map(id => state.config.outputs.find(output => output.id === id)?.frequencyHz));
      if (frequencies.size > 1) throw new Error(`分组 ${group.id} 内的 PWM 频率必须一致。`);
    }
    const config = { schemaVersion: 1, deviceName: name, overTempC, ntcSupplyMv,
      outputs: state.config.outputs.map(({ id, mode, frequencyHz, minStartPercent, ppr }) => ({ id, mode, frequencyHz, minStartPercent, ppr })),
      groups: state.config.groups.map(group => ({ id: group.id, outputs: [...group.outputs], tachOutput: group.tachOutput, curve: group.curve.map(point => [...point]) })) };
    const byteLength = new TextEncoder().encode(JSON.stringify(config)).length;
    if (byteLength > 4096) throw new Error('配置 JSON 超过 CONFIG 特征的 4096 字节上限。');
    return config;
  }

  async function renameDevice() {
    clearError();
    const name = document.getElementById('device-name').value.trim();
    const nameError = deviceNameError(name);
    if (nameError) return showError(nameError);
    try {
      await nativeRequest('rename', { name });
      state.config.deviceName = name;
      document.getElementById('connected-device-name').textContent = name;
      showToast('设备名称已更新');
    } catch (error) { showError(error.message); }
  }

  async function saveConfig() {
    clearError();
    try {
      const config = collectConfig();
      await nativeRequest('saveConfig', { config });
      state.config = config; showToast('配置已由设备校验并保存');
    } catch (error) { showError(error.message); }
  }

  function applyConfig(config) {
    if (!config || config.schemaVersion !== 1 || !Array.isArray(config.outputs) || !Array.isArray(config.groups)) throw new Error('设备返回的配置格式或版本无效。');
    state.config = { ...config, outputs: config.outputs.map(output => ({ ...output })), groups: config.groups.map(group => ({ ...group, outputs: [...group.outputs], curve: group.curve.map(point => [...point]) })) };
    renderConfig();
  }

  async function sendWifi(event) {
    event.preventDefault(); clearError();
    const ssidInput = document.getElementById('wifi-ssid');
    const passwordInput = document.getElementById('wifi-password');
    try {
      await requestWifi(ssidInput.value, passwordInput.value);
      showToast('配网信息已安全发送，等待设备连接 Wi-Fi');
    } catch (error) { showError(error.message); }
    finally { passwordInput.value = ''; }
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
    if (!file) return updateOtaAvailability();
    if (!file.name.toLowerCase().endsWith('.bin')) { showOtaResult('请选择 .bin 固件镜像。', true); return updateOtaAvailability(); }
    if (file.size <= 0 || file.size > 1966080) { showOtaResult('固件大小需大于 0 且不超过 1,966,080 字节（1.875 MiB）。', true); return updateOtaAvailability(); }
    state.file = file;
    document.getElementById('firmware-name').textContent = file.name;
    document.getElementById('firmware-size').textContent = `${(file.size / 1024).toFixed(1)} KiB · 仅在本机处理`;
    document.getElementById('ota-result').hidden = true;
    updateOtaAvailability();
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

  function waitForUploadToken(timeoutMs = 20000) {
    if (state.uploadToken) return Promise.resolve(state.uploadToken);
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => { state.authWaiter = null; reject(new Error('设备未返回 OTA 授权，请重新申请授权。')); }, timeoutMs);
      state.authWaiter = { resolve, timer };
    });
  }

  async function authorizeAndUpload() {
    clearError();
    const file = state.file;
    const ipv4 = state.status?.wifi?.ipv4;
    if (!file || file.size <= 0 || file.size > 1966080 || !file.name.toLowerCase().endsWith('.bin')) return showOtaResult('请先选择有效的 .bin 固件文件（最大 1,966,080 字节）。', true);
    if (!state.connected) return showOtaResult('请先通过蓝牙配对并连接设备。', true);
    if (!state.status?.wifi?.connected || !validIPv4(ipv4)) return showOtaResult('设备尚未通过 Wi-Fi 联网，暂时无法进行局域网升级。', true);
    state.authPending = true; state.uploadToken = null; updateOtaAvailability();
    document.getElementById('ota-progress-wrap').hidden = false;
    document.getElementById('ota-progress').value = 0;
    document.getElementById('ota-progress-label').textContent = '申请设备授权';
    try {
      await nativeRequest('authorizeOTA');
      const token = await waitForUploadToken();
      if (!token) throw new Error('授权已过期或缺失，请重新申请。');
      document.getElementById('ota-progress-label').textContent = '正在上传固件';
      const base64 = toBase64(await file.arrayBuffer());
      if (!state.connected || state.status?.wifi?.ipv4 !== ipv4) throw new Error('设备连接状态或地址已变化，请重新申请授权。');
      const result = await nativeRequest('uploadFirmware', { ipv4, fileName: file.name, base64, token });
      state.uploadToken = null;
      state.file = null;
      document.getElementById('firmware-file').value = "";
      document.getElementById('firmware-name').textContent = '选择固件文件';
      document.getElementById('firmware-size').textContent = '仅支持 .bin 文件，不会上传到公网';
      showOtaResult(result?.message || '固件已上传，设备正在校验并重启。');
      document.getElementById('ota-progress').value = 100;
      document.getElementById('ota-progress-value').textContent = '100%';
      document.getElementById('ota-progress-label').textContent = '上传完成';
    } catch (error) {
      state.uploadToken = null;
      const message = String(error?.message || '');
      const authError = /授权|token|401|403|OTA_AUTH_REQUIRED/i.test(message);
      // 409：设备已有 OTA 上传会话（protocol/README.md:98）；不能与授权失效混淆。
      const busyError = /409|正在接收|稍后重试/.test(message);
      showOtaResult(authError ? 'OTA 授权缺失或已过期，请重新申请授权后上传。'
        : busyError ? '设备正在接收固件（HTTP 409），请稍后重试。'
        : message, true);
    } finally {
      state.authPending = false;
      updateOtaAvailability();
    }
  }

  async function disconnect() {
    try { await nativeRequest('disconnect'); }
    catch (error) { showError(error.message); }
  }

  document.getElementById('scan-button').addEventListener('click', async () => {
    clearError(); state.devices.clear(); renderDevices();
    try {
      await nativeRequest('scan');
      setTimeout(() => { if (!state.connected) nativeRequest('stopScan').catch(() => {}); }, 12000);
    } catch (error) { showError(error.message); }
  });
  document.getElementById('disconnect-button').addEventListener('click', disconnect);
  document.getElementById('read-config-button').addEventListener('click', async () => {
    try { applyConfig(await nativeRequest('readConfig')); showToast('已读取设备配置'); }
    catch (error) { showError(error.message); }
  });
  document.getElementById('save-config-button').addEventListener('click', saveConfig);
  document.getElementById('rename-button').addEventListener('click', renameDevice);
  document.getElementById('save-config-button-bottom').addEventListener('click', saveConfig);
  document.getElementById('add-group-button').addEventListener('click', () => {
    let n = state.config.groups.length + 1;
    while (state.config.groups.some(group => group.id === `group_${n}`)) n++;
    state.config.groups.push({ id: `group_${n}`, outputs: [], tachOutput: null, curve: [[25, 0], [60, 100]] }); renderGroups();
  });
  document.getElementById('wifi-form').addEventListener('submit', sendWifi);
  document.getElementById('firmware-file').addEventListener('change', event => setSelectedFile(event.target.files?.[0] || null));
  document.getElementById('ota-button').addEventListener('click', authorizeAndUpload);

  state.bridgeAvailable = !!(window.AndroidBridge?.invoke || window.webkit?.messageHandlers?.thermo);
  window.thermoNativeResult = onNativeResult;
  window.thermoNativeEvent = onNativeEvent;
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
    rename: name => nativeRequest('rename', { name }),
    authorizeOTA: () => nativeRequest('authorizeOTA'),
    uploadFirmware: (ipv4, fileName, base64, token) => nativeRequest('uploadFirmware', { ipv4, fileName, base64, token })
  });

  if (!state.bridgeAvailable) {
    const notice = document.getElementById('bridge-notice');
    notice.textContent = '桌面浏览器预览：当前没有 Android / iOS 原生蓝牙桥。此页面不会伪造在线设备或状态；扫描、配网、配置保存和 OTA 需在手机应用中操作。';
    notice.hidden = false;
  }
  renderConfig(); renderStatus(null); renderDevices(); setConnection(false, '未连接');
})();







