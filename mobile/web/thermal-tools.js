(() => {
  'use strict';

  const OUTPUTS = Object.freeze(['fan_a', 'fan_b', 'pump']);
  const LABELS = Object.freeze({ fan_a: '风扇 A', fan_b: '风扇 B', pump: '水泵' });
  const MAX_IMPORT_BYTES = 16 * 1024;
  const MAX_SCHEMES = 8;
  const inRange = (value, min, max) => Number.isFinite(value) && value >= min && value <= max;
  const u32 = value => Number.isInteger(value) && inRange(value, 0, 0xffffffff);
  const exactKeys = (value, keys) => !!value && typeof value === 'object' && !Array.isArray(value) &&
    Object.keys(value).length === keys.length && keys.every(key => Object.prototype.hasOwnProperty.call(value, key));

  // 原生 <select> 被本模块直接改写值后，通知 app.js 同步自定义下拉的显示。
  // Node 单测（无 window）或缺少该接口的旧壳里静默跳过。
  const syncCustomSelects = () => {
    if (typeof window === 'undefined') return;
    window.thermoSelects?.sync?.();
  };

  // 先用 JSON.parse 校验语法，再检查原文中会被 JSON.parse 静默覆盖的同名键（含转义键）。
  function parseImport(text) {
    if (typeof text !== 'string' || text.length > MAX_IMPORT_BYTES || new TextEncoder().encode(text).length > MAX_IMPORT_BYTES) {
      throw new Error('曲线 JSON 不能超过 16 KiB。');
    }
    text = text.replace(/^\uFEFF/, '');
    let value;
    try { value = JSON.parse(text); }
    catch (_) { throw new Error('曲线 JSON 格式无效。'); }
    const objects = [];
    for (const [token] of text.matchAll(/"(?:\\[\s\S]|[^"\\])*"\s*:|"(?:\\[\s\S]|[^"\\])*"|[{}]/g)) {
      if (token === '{') objects.push(new Set());
      else if (token === '}') objects.pop();
      else if (token.endsWith(':')) {
        const key = JSON.parse(token.slice(0, -1));
        const keys = objects[objects.length - 1];
        if (keys.has(key)) throw new Error('曲线 JSON 含重复字段。');
        keys.add(key);
      }
    }
    if (!exactKeys(value, ['schemaVersion', 'groups']) || value.schemaVersion !== 1) {
      throw new Error('仅接受 schemaVersion: 1 与 groups，不能包含接线、保护阈值等配置。');
    }
    return validateGroups(value.groups, false);
  }

  function normalizeCurve(curve, id) {
    if (!Array.isArray(curve) || !inRange(curve.length, 2, 16)) throw new Error(`分组 ${id} 的曲线须有 2–16 个节点。`);
    let previous = -1;
    return curve.map(point => {
      if (!Array.isArray(point) || point.length !== 2 || !inRange(point[0], 0, 90) || !inRange(point[1], 0, 100)) {
        throw new Error(`分组 ${id} 的节点须为 [0–90°C, 0–100%] 的有效数值。`);
      }
      // 固件按 f32 存储；禁止舍入后重合的温度，也用同一种精度核对读回结果。
      const [temperature, duty] = point.map(Math.fround);
      if (temperature <= previous) throw new Error(`分组 ${id} 的节点温度必须严格递增，且固件精度下不能重合。`);
      previous = temperature;
      return [temperature, duty];
    });
  }

  function validateGroups(groups, withOutputs, exact = true) {
    if (!Array.isArray(groups) || !inRange(groups.length, 1, OUTPUTS.length)) throw new Error('须指定 1–3 个分组。');
    const ids = new Set();
    const members = new Set();
    const keys = withOutputs ? ['id', 'outputs', 'curve'] : ['id', 'curve'];
    return groups.map(group => {
      if ((exact && !exactKeys(group, keys)) || !group || typeof group.id !== 'string' || !group.id) {
        throw new Error('分组字段无效；回传分组仅允许 id 与 curve。');
      }
      const { id } = group;
      if (ids.has(id)) throw new Error(`分组 ${id} 重复。`);
      ids.add(id);
      const curve = normalizeCurve(group.curve, id);
      if (!withOutputs) return { id, curve };
      if (!Array.isArray(group.outputs) || !inRange(group.outputs.length, 1, OUTPUTS.length)) {
        throw new Error(`分组 ${id} 的成员无效。`);
      }
      for (const output of group.outputs) {
        if (!OUTPUTS.includes(output) || members.has(output)) throw new Error(`分组 ${id} 的成员无效或重复。`);
        members.add(output);
      }
      return { id, outputs: [...group.outputs], curve };
    });
  }

  function configGroups(config) {
    if (config?.schemaVersion !== 1 || !Array.isArray(config.outputs) || !inRange(config.overTempC, 0, 90)) {
      throw new Error('设备回读的配置格式或版本无效。');
    }
    return validateGroups(config.groups, true, false);
  }

  function sameMembers(left, right) {
    return left.length === right.length && left.every(output => right.includes(output));
  }

  function sameCurve(left, right) {
    return left.length === right.length && left.every(([temperature, duty], index) =>
      Math.fround(temperature) === Math.fround(right[index][0]) && Math.fround(duty) === Math.fround(right[index][1]));
  }

  function makePreview(config, proposed) {
    const current = configGroups(config);
    const before = proposed.map(group => {
      const saved = current.find(candidate => candidate.id === group.id);
      if (!saved) throw new Error(`设备没有分组 ${group.id}，无法套用。`);
      if (group.outputs && !sameMembers(group.outputs, saved.outputs)) {
        throw new Error(`分组 ${group.id} 的接口成员已变化，不能套用此方案。`);
      }
      return saved;
    });
    const groups = proposed.map(({ id, curve }, index) => ({ id, outputs: [...before[index].outputs], curve }));
    return { before, groups };
  }

  function matchesConfig(config, expected) {
    const actual = configGroups(config);
    return expected.every(group => actual.some(candidate => candidate.id === group.id &&
      sameMembers(candidate.outputs, group.outputs) && sameCurve(candidate.curve, group.curve)));
  }

  function readHistory(value, output) {
    if (value?.schemaVersion !== 1 || value.output !== output || !OUTPUTS.includes(output) || !u32(value.generation) ||
        !Array.isArray(value.bins) || value.bins.length > 18) throw new Error('设备返回的温区统计格式无效。');
    const seen = new Set();
    const bins = value.bins.map(row => {
      if (!row) throw new Error('设备返回了无效的温区样本。');
      const { lowerC, upperC, samples, averageDutyPercent, rpmSamples, averageRpm } = row;
      if (!inRange(lowerC, 0, 85) || lowerC % 5 !== 0 || upperC !== lowerC + 5 || seen.has(lowerC) ||
          !u32(samples) || !u32(rpmSamples) || rpmSamples > samples ||
          (samples ? !inRange(averageDutyPercent, 0, 100) : averageDutyPercent !== null && averageDutyPercent !== 0) ||
          (rpmSamples ? !inRange(averageRpm, 0, 0xffffffff) : averageRpm !== null)) {
        throw new Error('设备返回了无效的温区样本。');
      }
      seen.add(lowerC);
      return { lowerC, upperC, samples, averageDutyPercent: samples ? averageDutyPercent : null, rpmSamples, averageRpm };
    }).sort((left, right) => left.lowerC - right.lowerC);
    return { schemaVersion: 1, generation: value.generation, output, bins };
  }

  function buildExport(config, snapshots) {
    const groups = configGroups(config).map((group, index) => ({
      ...group,
      tachOutput: group.outputs.includes(config.groups[index].tachOutput) ? config.groups[index].tachOutput : null
    }));
    const outputs = OUTPUTS.map(id => readHistory(snapshots.find(value => value?.output === id), id));
    if (outputs.some(value => value.generation !== outputs[0].generation)) {
      throw new Error('读取期间统计代次变化，请重新导出。');
    }
    // 只构建明确定义的字段。切勿透传配置、状态、BLE 设备对象或原始历史行。
    return {
      schemaVersion: 1,
      configuration: { overTempC: config.overTempC, groups },
      history: {
        generation: outputs[0].generation, binWidthC: 5, sampleIntervalSeconds: 5,
        outputs: outputs.map(({ output, bins }) => ({ output, bins }))
      },
      aiInstructions: {
        returnFormat: { schemaVersion: 1, groups: [{ id: groups[0].id, curve: groups[0].curve }] },
        constraints: [
          '只回传示例形状的 JSON；只列出要替换曲线的现有分组，不回传接口成员、接线、频率、保护阈值或其他配置。',
          '节点为 [温度 °C, 输出百分比]；每组 2–16 点，温度范围 0–90°C，转为 f32 后仍严格递增，百分比范围 0–100。',
          '不得削弱设备故障保护；样本不足的温区不宣称已优化。'
        ],
        limitations: [
          '统计是当前曲线下的观察结果，不是逐条时间序列，不是风量或能耗测试；输出百分比与实测 RPM 不等价。',
          '仅在运行中聚合于 RAM；重启或温控参数变更后重新统计。不包含温度失效、故障保护、临时控制或 OTA。',
          '0–90°C 每 5°C 一区（最后一区含 90°C）；空区可能省略。日常仅测各组选定口，无有效测速显示 null，不代表 0 RPM。'
        ]
      }
    };
  }

  // 各次读取都绑定发起时的连接，断开或重连即不再发后续命令。
  function scopedRequest(request, active) {
    const ensureActive = () => { if (!active()) throw new Error('设备连接已变化，请在重新连接后重试。'); };
    return async (action, payload) => {
      ensureActive();
      const result = await request(action, payload);
      ensureActive();
      return result;
    };
  }

  async function confirmCurves(request, preview, invalidateReadback) {
    if (!matchesConfig(await request('readConfig'), preview.before)) {
      invalidateReadback();
      throw new Error('设备分组或曲线已变化，请重新读取设备配置并生成预览。');
    }
    // 写入回执不是校验；从此不能以之前的缓存为依据再次保存整份配置。
    invalidateReadback();
    try {
      await request('replaceThermalCurves', { groups: preview.groups });
    } catch (error) {
      throw new Error(`曲线写入未获确认：${error.message} 请重新读取设备配置。`);
    }
    let actual;
    try {
      actual = await request('readConfig');
      if (!matchesConfig(actual, preview.groups)) throw new Error('曲线或分组成员与预览不一致。');
    } catch (error) {
      throw new Error(`未能确认曲线已保存：${error.message} 请重新读取设备配置。`);
    }
    return actual;
  }

  function validateSchemes(value) {
    if (!Array.isArray(value?.schemes) || value.schemes.length > MAX_SCHEMES) throw new Error('手机返回的本机方案格式无效。');
    return value.schemes.map(scheme => ({ name: schemeName(scheme?.name), groups: validateGroups(scheme?.groups, true) }));
  }

  function schemeName(value) {
    const name = typeof value === 'string' ? value.trim() : '';
    if (!name || name.length > 48 || /[\u0000-\u001f\u007f]/.test(name)) throw new Error('方案名称须为 1–48 个字符，不能包含控制字符。');
    return name;
  }

  function canUseFan(mode, action) {
    return action === 'self_test' ? mode === 'three_wire' || mode === 'four_wire'
      : action === 'full_speed' && (mode === 'four_wire' || mode === 'independent_pwm');
  }

  function createUi({
    document, state, request, updateConfig, refresh, onCapability, isOutputConfigured, hasCurveDraft, acceptCurves, showToast, available
  }) {
    if (!available) return null;
    const $ = id => document.getElementById(id);
    const node = (tag, text) => {
      const element = document.createElement(tag);
      if (text !== undefined) element.textContent = text;
      return element;
    };
    const on = (id, type, handler) => $(id).addEventListener(type, handler);
    const onClick = (id, handler) => on(id, 'click', handler);
    let capability = null;
    let detecting = null;
    let operation = null;
    let temporaryCommand = null;
    let history = null;
    let historyMessage = '';
    let schemes = null;
    let preview = null;
    let deleteIndex = null;
    let fileRead = 0;

    const active = connection => !!connection && state.connected === connection && !state.disconnecting;
    const supported = () => !!state.connected && capability === true;
    const temporary = () => supported() ? state.status?.temporaryFan : null;
    const hasTemporaryControl = () => !!temporaryCommand || temporary()?.state === 'running';
    const canOperate = () => supported() && !state.disconnecting && !state.configBusy && !state.authPending && !operation;
    const selected = () => $('thermal-scheme-select').value === '' ? -1 : Number($('thermal-scheme-select').value);
    const setMessage = (id, message) => {
      const target = $(id);
      if (target.textContent !== message) target.textContent = message;
      target.hidden = !message;
    };
    const reportError = message => {
      setMessage('thermal-error', message);
      if (message && state.detail === 'thermal') $('thermal-error').scrollIntoView({ block: 'nearest' });
    };
    const fmt = value => Number.isFinite(value) ? String(Number(value.toPrecision(9))) : '—';

    function render() {
      const ready = supported();
      const free = canOperate();
      const writable = free && !hasTemporaryControl();
      const local = !!state.connected?.id && schemes !== null;
      $('thermal-tools').hidden = !ready;
      setMessage('thermal-capability', ready ? '' : !state.connected ? '请先在设置页连接设备。'
        : capability === false ? '当前固件不支持运行统计与风扇工具，请升级固件。原有连接和调速功能仍可用。'
        : capability === 'error' ? '未能确认设备是否支持运行统计，请重试。' : '正在检查固件支持情况…');
      $('thermal-retry-capabilities').hidden = capability !== 'error';
      $('thermal-history-output').disabled = !free;
      $('thermal-refresh').disabled = !free;
      for (const id of ['thermal-copy', 'thermal-save-file']) $(id).disabled = !writable;
      for (const id of ['thermal-import-text', 'thermal-import-file', 'thermal-import-preview']) $(id).disabled = !writable;
      $('thermal-scheme-select').disabled = !free || !local || !schemes.length;
      $('thermal-scheme-name').disabled = !free || !local;
      $('thermal-scheme-save').disabled = !free || !local || schemes.length >= MAX_SCHEMES;
      for (const id of ['thermal-scheme-rename', 'thermal-scheme-delete']) $(id).disabled = !free || !local || !schemes[selected()];
      $('thermal-scheme-apply').disabled = !writable || !local || !schemes[selected()];
      $('thermal-scheme-reload').disabled = !free || !state.connected?.id;
      $('thermal-confirm').disabled = !writable || !preview;
      $('thermal-preview-cancel').disabled = !!operation;
      $('thermal-scheme-delete-confirm').disabled = !free || !local || !schemes[deleteIndex];
      $('thermal-scheme-delete-box').hidden = deleteIndex === null;
      setMessage('thermal-scheme-status', !state.connected?.id ? '当前连接没有可用于区分设备的本机标识。'
        : schemes ? `${schemes.length} / ${MAX_SCHEMES} 套 · 仅保存在本机` : '等待读取本机方案。');
      renderTemporary(ready);
    }

    function renderTemporary(ready) {
      const temp = temporary();
      const running = temp?.state === 'running';
      const output = OUTPUTS.includes(temp?.output) ? LABELS[temp.output] : '';
      const name = temp?.mode === 'self_test' ? '测速自检' : '一键满速';
      const seconds = Number.isFinite(temp?.remainingSeconds) ? Math.max(0, Math.ceil(temp.remainingSeconds)) : null;
      let message = '自动温控中';
      if (temporaryCommand) message = '等待设备确认临时控制…';
      else if (!temp) message = '等待读取设备临时控制状态。';
      else if (running) message = `${output} ${name}中${seconds === null ? '' : ` · 剩余 ${seconds} 秒`}`;
      else if (temp.state === 'completed' && temp.mode === 'self_test') {
        message = Number.isFinite(temp.maxRpm) ? `${output} 自检最高 ${temp.maxRpm} RPM · 已恢复自动`
          : `${output} 未读到测速信号，请检查接线和 PPR。已恢复自动。`;
      } else if (temp.state === 'completed') message = `${output} 满速已结束，已恢复自动。`;
      else if (temp.state === 'stopped') message = `${output} 临时控制已退出，设备已接管输出。`;
      setMessage('thermal-temporary-status', message);
      setMessage('thermal-active-shortcut', running ? message : '');
      const faults = Array.isArray(state.status?.faults) && state.status.faults.length > 0;
      const otaBusy = state.status?.ota && !['idle', 'failed'].includes(state.status.ota.state);
      const fanReady = ready && !!temp && !running && !temporaryCommand && !state.disconnecting &&
        !state.configBusy && !state.authPending && !state.wifiBusy && !faults && !otaBusy;
      for (const id of ['fan_a', 'fan_b']) {
        const mode = state.savedConfig?.outputs.find(item => item.id === id)?.mode;
        const configured = isOutputConfigured(id);
        $(`thermal-test-${id}`).disabled = !fanReady || !configured || !canUseFan(mode, 'self_test');
        $(`thermal-full-${id}`).disabled = !fanReady || !configured || !canUseFan(mode, 'full_speed');
        setMessage(`thermal-fan-note-${id}`, !mode ? '等待读取已保存的接口接线设置。'
          : !configured ? '请先在调速页确认并保存该接口的接线方式。' : mode === 'three_wire' ? '三线：EN 供电线斩波调速 + FG 测速；风扇 A/B 共用供电，自检可能使两口同时上电，不支持单口满速。'
          : mode === 'two_wire' ? '两线：EN 供电线斩波调速，无 FG 测速；不支持测速自检或单口满速。'
          : mode === 'four_wire' ? '四线：支持 FG 测速自检和单口 PWM 满速。'
          : mode === 'independent_pwm' ? '独立 PWM：支持单口满速，不支持 FG 自检。' : '该接线方式不支持临时控制。');
      }
      $('thermal-stop').disabled = !ready || !running || !!temporaryCommand || state.disconnecting;
    }

    async function run(task) {
      if (!canOperate()) return;
      const connection = state.connected;
      const mine = {};
      operation = mine;
      reportError('');
      render();
      const scoped = scopedRequest(request, () => active(connection));
      try { await task(scoped, connection); }
      catch (error) { if (active(connection) && operation === mine) reportError(error.message); }
      finally {
        if (operation === mine) { operation = null; render(); }
      }
    }

    async function detect() {
      const connection = state.connected;
      if (!active(connection) || detecting || typeof capability === 'boolean') return;
      detecting = connection;
      capability = null;
      render();
      try {
        const result = await request('getThermalCapabilities');
        if (active(connection)) capability = typeof result?.supported === 'boolean' ? result.supported : 'error';
      } catch (_) { if (active(connection)) capability = 'error'; }
      finally {
        if (detecting === connection) { detecting = null; render(); onCapability(); }
      }
      if (active(connection) && supported() && state.detail === 'thermal') loadDetail();
    }

    function renderHistory() {
      const rows = history?.bins || [];
      $('thermal-history-table-wrap').hidden = !rows.length;
      $('thermal-history-rows').replaceChildren(...rows.map(row => {
        const tr = node('tr');
        const range = node('th', `${row.lowerC}–${row.upperC} °C`);
        range.scope = 'row';
        tr.append(range, node('td', row.samples), node('td', row.samples ? `${fmt(row.averageDutyPercent)}%` : '—'),
          node('td', row.rpmSamples ? `${fmt(row.averageRpm)} RPM · ${row.rpmSamples} 个` : '无测速'));
        return tr;
      }));
      setMessage('thermal-history-status', historyMessage);
    }

    async function loadHistory(scoped, connection) {
      const output = $('thermal-history-output').value;
      history = null;
      historyMessage = `正在读取${LABELS[output]}的温区统计…`;
      renderHistory();
      try {
        const response = readHistory(await scoped('readThermalHistory', { output }), output);
        if (!active(connection)) return;
        history = response;
        historyMessage = history.bins.some(row => row.samples) ? '已读取运行中的聚合统计。' : '当前尚无常规运行样本。';
      } catch (error) {
        if (!active(connection)) return;
        historyMessage = '未能读取温区统计。';
        throw error;
      } finally {
        if (active(connection)) renderHistory();
      }
    }

    function renderSchemes(index = 0) {
      const picker = $('thermal-scheme-select');
      picker.replaceChildren(...(schemes?.length ? schemes.map((scheme, i) => {
        const option = node('option', scheme.name);
        option.value = String(i);
        return option;
      }) : [Object.assign(node('option', '暂无本机方案'), { value: '' })]));
      if (schemes?.[index]) picker.value = String(index);
      // 原生 select 的选中项是被程序改写的：通知自定义下拉同步显示。
      syncCustomSelects();
      render();
    }

    async function loadSchemes(scoped, connection) {
      if (!connection.id) return;
      schemes = validateSchemes(await scoped('loadThermalSchemes', { deviceId: connection.id }));
      renderSchemes();
    }

    function loadDetail() {
      // 配置初读与能力探测可同时进行，等配置锁释放再读历史，避免漏掉首次进入。
      if (!supported() || !canOperate()) return;
      void run(async (scoped, connection) => {
        const results = await Promise.allSettled([loadHistory(scoped, connection), schemes === null && loadSchemes(scoped, connection)]);
        const errors = results.filter(result => result.status === 'rejected').map(result => result.reason.message);
        if (errors.length) throw new Error(errors.join(' '));
      });
    }

    function clearPreview() {
      preview = null;
      $('thermal-preview').hidden = true;
      $('thermal-preview-groups').replaceChildren();
    }

    function renderPreview(result, source, connection) {
      preview = { ...result, source, connection };
      $('thermal-preview-groups').replaceChildren(...result.groups.map((group, index) => {
        const section = node('article');
        section.className = 'group-card thermal-preview-card';
        section.append(node('h3', group.id), node('p', group.outputs.map(id => LABELS[id]).join('、')));
        const comparison = node('div');
        comparison.className = 'thermal-comparison';
        for (const [label, curve] of [['设备已保存', result.before[index].curve], ['即将写入', group.curve]]) {
          const column = node('div');
          column.append(node('strong', label));
          const list = node('ol');
          for (const [temperature, duty] of curve) list.append(node('li', `${fmt(temperature)} °C → ${fmt(duty)}%`));
          column.append(list);
          comparison.append(column);
        }
        section.append(comparison);
        return section;
      }));
      $('thermal-preview').hidden = false;
      $('thermal-preview').focus();
    }

    function prepare(source, proposal) {
      if (hasTemporaryControl()) return;
      clearPreview();
      void run(async (scoped, connection) => {
        const proposed = proposal();
        await updateConfig(async () => {
          const result = makePreview(await scoped('readConfig'), proposed);
          if (state.detail === 'thermal') renderPreview(result, source, connection);
        }, false, true);
      });
    }

    function applyPreview() {
      const target = preview;
      if (!target || !active(target.connection) || hasTemporaryControl()) return;
      void run(async scoped => {
        if (hasCurveDraft()) throw new Error('调速曲线页有未保存的修改，请先保存或重新读取设备配置。');
        clearPreview();
        await updateConfig(async () => {
          const verified = await confirmCurves(scoped, target, () => { state.savedConfig = null; });
          acceptCurves(verified);
          history = null;
          historyMessage = '曲线已确认，请刷新温区统计。';
          renderHistory();
          showToast('设备回读已确认曲线和分组成员。');
        }, false, true);
      });
    }

    function exportJson(action) {
      if (hasTemporaryControl()) return;
      void run(async scoped => {
        let text;
        await updateConfig(async () => {
          const before = await scoped('readConfig');
          const snapshots = [];
          for (const output of OUTPUTS) snapshots.push(await scoped('readThermalHistory', { output }));
          const after = await scoped('readConfig');
          if (JSON.stringify(before) !== JSON.stringify(after)) throw new Error('读取期间设备配置变化，请重新导出。');
          text = JSON.stringify(buildExport(after, snapshots), null, 2);
        }, false, true);
        const result = await scoped(action, { text });
        if (result?.cancelled || result?.canceled) return;
        showToast(action === 'copyThermalJson' ? '统计 JSON 已复制。' : '统计 JSON 已保存。');
      });
    }

    async function storeSchemes(scoped, connection, next, index, message) {
      await scoped('saveThermalSchemes', { deviceId: connection.id, schemes: next });
      schemes = next;
      deleteIndex = null;
      clearPreview();
      renderSchemes(index);
      showToast(message);
    }

    function editSchemes(action) {
      const index = action === 'delete' ? deleteIndex : selected();
      if (!schemes || (action !== 'save' && !schemes[index])) return;
      void run(async (scoped, connection) => {
        const next = [...schemes];
        if (action === 'delete') {
          next.splice(index, 1);
          await storeSchemes(scoped, connection, next, Math.max(0, index - 1), '已删除本机方案。');
          return;
        }
        const name = schemeName($('thermal-scheme-name').value);
        if (next.some((scheme, i) => scheme.name === name && (action === 'save' || i !== index))) {
          throw new Error('已有同名本机方案，请使用其他名称。');
        }
        if (action === 'rename') {
          next[index] = { ...next[index], name };
          await storeSchemes(scoped, connection, next, index, '本机方案已改名。');
        } else {
          if (next.length >= MAX_SCHEMES) throw new Error('每台设备最多保存 8 套本机方案。');
          let groups;
          await updateConfig(async () => { groups = configGroups(await scoped('readConfig')); }, false, true);
          next.push({ name, groups });
          await storeSchemes(scoped, connection, next, next.length - 1, '已保存设备当前曲线为本机方案。');
        }
        $('thermal-scheme-name').value = '';
      });
    }

    async function commandFan(mode, output) {
      const button = mode === 'stop' ? 'thermal-stop' : `thermal-${mode === 'self_test' ? 'test' : 'full'}-${output}`;
      if ($(button).disabled) return;
      const connection = state.connected;
      const mine = {};
      const scoped = scopedRequest(request, () => active(connection));
      temporaryCommand = mine;
      reportError('');
      refresh();
      try {
        await scoped('setTemporaryFan', output ? { mode, output } : { mode });
        try { await scoped('readStatus'); }
        catch (error) { if (active(connection)) reportError(`指令已发送，但未能读取控制状态：${error.message}`); }
      } catch (error) { if (active(connection)) reportError(error.message); }
      finally {
        if (temporaryCommand === mine) { temporaryCommand = null; refresh(); }
      }
    }

    for (const entry of document.querySelectorAll('[data-thermal-entry]')) entry.hidden = false;
    onClick('thermal-retry-capabilities', detect);
    for (const [id, type] of [['thermal-refresh', 'click'], ['thermal-history-output', 'change']]) {
      on(id, type, () => { void run(loadHistory); });
    }
    onClick('thermal-copy', () => exportJson('copyThermalJson'));
    onClick('thermal-save-file', () => exportJson('saveThermalJson'));
    on('thermal-import-text', 'input', () => { fileRead++; if (preview?.source === 'import') clearPreview(); });
    on('thermal-import-file', 'change', async event => {
      const file = event.currentTarget.files?.[0];
      event.currentTarget.value = '';
      if (!file || !canOperate() || hasTemporaryControl()) return;
      const connection = state.connected;
      const token = ++fileRead;
      if (preview?.source === 'import') clearPreview();
      reportError('');
      try {
        if (file.size > MAX_IMPORT_BYTES) throw new Error('曲线 JSON 文件不能超过 16 KiB。');
        const bytes = await file.arrayBuffer();
        if (!active(connection) || token !== fileRead || state.detail !== 'thermal') return;
        try { $('thermal-import-text').value = new TextDecoder('utf-8', { fatal: true }).decode(bytes); }
        catch (_) { throw new Error('曲线 JSON 文件须为 UTF-8 编码。'); }
        prepare('import', () => parseImport($('thermal-import-text').value));
      } catch (error) { if (active(connection) && token === fileRead) reportError(error.message); }
    });
    onClick('thermal-import-preview', () => prepare('import', () => parseImport($('thermal-import-text').value)));
    onClick('thermal-scheme-reload', () => { void run(loadSchemes); });
    on('thermal-scheme-select', 'change', () => {
      deleteIndex = null;
      if (preview?.source === 'scheme') clearPreview();
      render();
    });
    onClick('thermal-scheme-save', () => editSchemes('save'));
    onClick('thermal-scheme-rename', () => editSchemes('rename'));
    onClick('thermal-scheme-delete', () => {
      deleteIndex = selected();
      setMessage('thermal-scheme-delete-label', `删除本机方案「${schemes[deleteIndex].name}」？不会修改设备。`);
      render();
    });
    onClick('thermal-scheme-delete-cancel', () => { deleteIndex = null; render(); });
    onClick('thermal-scheme-delete-confirm', () => editSchemes('delete'));
    onClick('thermal-scheme-apply', () => prepare('scheme', () => schemes[selected()].groups));
    onClick('thermal-preview-cancel', clearPreview);
    onClick('thermal-confirm', applyPreview);
    for (const id of ['fan_a', 'fan_b']) {
      onClick(`thermal-test-${id}`, () => { void commandFan('self_test', id); });
      onClick(`thermal-full-${id}`, () => { void commandFan('full_speed', id); });
    }
    onClick('thermal-stop', () => { void commandFan('stop'); });

    return Object.freeze({
      render, hasTemporaryControl, supportsThreeWire: supported,
      invalidateHistory() {
        history = null;
        historyMessage = '设备配置已提交，请刷新温区统计。';
        renderHistory();
      },
      onConnectionChange() {
        capability = detecting = operation = temporaryCommand = history = schemes = deleteIndex = null;
        historyMessage = '';
        fileRead++;
        $('thermal-history-output').value = 'fan_a';
        $('thermal-import-text').value = '';
        $('thermal-scheme-name').value = '';
        // 上面直接改了原生 select 的值：同步自定义下拉的显示。
        syncCustomSelects();
        clearPreview();
        reportError('');
        renderHistory();
        renderSchemes();
        if (state.connected) void detect();
      },
      enter() { if (supported()) loadDetail(); else void detect(); },
      leave() { fileRead++; clearPreview(); deleteIndex = null; render(); },
      onConfigAvailable() {
        if (state.detail === 'thermal' && supported() && !historyMessage) loadDetail();
      }
    });
  }

  const tools = Object.freeze({
    parseImport, makePreview, matchesConfig, readHistory, buildExport, scopedRequest, confirmCurves, canUseFan, createUi
  });
  if (typeof module !== 'undefined' && module.exports) module.exports = tools;
  else window.thermoThermalTools = tools;
})();
