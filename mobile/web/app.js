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
  // 输出设置的字段帮助文本与接线模式说明。气泡内容按数组逐行显示（每条一行），避免长说明糊成一段。
  // 两线/三线由固件对 EN 供电线斩波调速（占空比 = 导通比例）：斩波频率用 100–1000 Hz，
  // 最小启动占空比在所有模式下都生效；四线仍按 Intel 规范用 25 kHz 驱动第 4 脚。
  const PWM_FREQUENCY_HINT = [
    '四线 / 独立 PWM：第 4 脚控制频率，按 Intel 规范取 25 kHz（25000）。',
    '两线 / 三线：对供电（EN）斩波调速，取 100–1000 Hz；默认 25 kHz 会被供电电容平滑，基本没有调速效果。',
    '同一组内所有输出频率必须一致，改动后设备会重启。'
  ];
  const MIN_START_HINT = ['低于此占空比负载可能起转不了；两线/三线斩波模式同样有效。'];
  const PPR_HINT = [
    '转一圈发出几个测速脉冲：标准四线风扇为 2，部分风扇/水泵为 1。',
    '填错只影响显示的 RPM；温控用占空比曲线，不影响安全。',
    '两线/三线斩波时 FG 信号可能读数异常，属正常现象。'
  ];
  const EN_CHOPPING_MODES = Object.freeze(['two_wire', 'three_wire']);
  const CONTROL_PIN_MODES = Object.freeze(['four_wire', 'independent_pwm']);
  // 负载接线按“引出线数量”选择；选三线时再选第三根线是测速（FG）还是 PWM 控制线。
  const WIRING_LINE_OPTIONS = Object.freeze([
    ['two', '两根线（仅供电）'],
    ['three', '三根线'],
    ['four', '四根线（PWM + 测速）'],
    ['special', '特殊接线']
  ]);
  const THIRD_WIRE_OPTIONS = Object.freeze({
    fan: [['tach', '测速（FG）'], ['pwm', 'PWM 控制线']],
    pump: [['pwm', 'PWM 控制线']]
  });
  // 特殊接线：只接 PWM / PWM + 测速 / 两口并用（供电并联，信号只接其中一个口）。
  const SPECIAL_WIRING_OPTIONS = Object.freeze([
    ['pwm', '只接 PWM'],
    ['pwm_tach', 'PWM + 测速'],
    ['parallel', '两口并用']
  ]);
  const PARALLEL_CONTROL_OPTIONS = Object.freeze([
    ['none_pwm', '无 PWM（供电斩波）'],
    ['pwm', '有 PWM（第 4 脚）'],
    ['pwm_tach', '有 PWM + 测速']
  ]);
  const WIRING_HINT = [
    '两根线：只有供电与地，无测速；靠 EN 供电斩波调速。',
    '三根线：第 2 脚供电 + 第三根信号线；再选第三根是测速（FG）还是 PWM 控制线。',
    '四根线：第 4 脚 PWM 调速 + FG 测速，支持测速自检。',
    '特殊接线：只接 PWM / PWM + 测速 / 两口并用（供电并联，信号只接一个口）。',
    '风扇 A/B 共用同一路风扇电源：任一路为两线/三线时必须同组同速。'
  ];
  const THIRD_WIRE_HINT = [
    '测速（FG）：只回传转速，调速仍靠 EN 供电斩波。',
    'PWM 控制线：接第 4 脚，直接调节负载转速（反相开漏，默认 25 kHz），没有转速反馈。'
  ];
  const SPECIAL_WIRING_HINT = [
    '只接 PWM：负载只接第 4 脚 PWM 信号（供电由负载自备），没有测速。',
    'PWM + 测速：第 4 脚 PWM + FG 测速，支持测速自检与转速换算。',
    '两口并用：一个负载的供电并联到两个口，PWM/测速只接其中一个口；两个口同频率同曲线。'
  ];
  const PARALLEL_CONTROL_HINT = [
    '无 PWM：两个口都对供电（EN）斩波调速，只有风扇 A + 风扇 B 可以并联。',
    '有 PWM：控制口输出第 4 脚 PWM，另一个口只负责供电（EN 常通），无测速。',
    '有 PWM + 测速：控制口第 4 脚 PWM + FG 测速，另一个口只负责供电。'
  ];
  const PARALLEL_PARTNER_HINT = [
    '并联接口：同一负载供电并联到两个口，两个口会自动使用相同频率与同一条曲线。',
    '没有 PWM 的负载只能用风扇 A + 风扇 B；有 PWM 的负载可与水泵并联。'
  ];
  const RPM_HINT = [
    '满速（100% 占空比）时负载的转速，用于把占空比换算成转速显示。',
    '带测速的三线/四线可点「检测转速」自动读取；没有测速的负载可手填铭牌满速。',
    '数值只保存在手机本机（按设备 + 接口），不写入设备配置。'
  ];
  const DETECT_RPM_HINT = [
    '检测转速：临时让负载满速运行并读取最高转速，完成后自动恢复。',
    '三线/四线风扇用固件测速自检（约 10 秒）；水泵通过临时写入 100% 曲线再恢复原曲线来测量。',
    '运行期间不要离开页面或断开蓝牙；检测到故障时请先处理故障。'
  ];
  const MODE_NOTES = Object.freeze({
    two_wire: '两线：只有供电与地，没有测速线，也没有第 4 脚控制线。调速只能对供电（EN）斩波，占空比即导通比例，0% 断电、100% 全速。',
    three_wire: '三线·测速：第三根是测速信号（FG），调速靠 EN 供电斩波，可显示 RPM。风扇 A/B 共用同一路风扇电源，任一路为两线/三线时必须归入同一个组（只能同速）。',
    independent_pwm: '三线·PWM：第三根是 PWM 控制线，接第 4 脚（反相开漏，默认 25 kHz）；没有测速。负载供电由第 2 脚常通。',
    four_wire: '四线：第 4 脚 PWM 调速 + FG 测速，频率按 Intel 规范取 25000 Hz。'
  });
  const SPECIAL_MODE_NOTES = Object.freeze({
    pwm: '特殊接线·只接 PWM：只用第 4 脚输出 PWM，供电与测速都不经过本板；没有转速反馈。',
    pwm_tach: '特殊接线·PWM + 测速：第 4 脚 PWM 调速 + FG 测速，可检测转速并按占空比换算显示。',
    parallel_none_pwm: '特殊接线·两口并用（无 PWM）：两个口对供电（EN）斩波同步调速，只有风扇 A + 风扇 B 可用；无测速。',
    parallel_pwm: '特殊接线·两口并用（有 PWM）：控制口输出第 4 脚 PWM，另一个口只供电（EN 常通）；无测速。',
    parallel_pwm_tach: '特殊接线·两口并用（有 PWM + 测速）：控制口 PWM + FG 测速，另一个口只供电；可检测转速。'
  });
  // 4 线/独立 PWM（第 4 脚控制）与两线/三线（EN 斩波）互相切换时的默认频率；其它切换不动用户输入。
  const CHOPPING_DEFAULT_HZ = 250;
  const FOUR_WIRE_DEFAULT_HZ = 25000;
  const MAX_RPM = 99999;
  // 固件错误码 -> 可读文案（配置被拒时统一翻译）。
  const FAN_EN_GROUP_ERROR = '风扇 A/B 中有一个使用两线或三线模式，两者共用同一路风扇电源，必须归入同一个组。';
  const DEVICE_ERROR_MESSAGES = Object.freeze({ fan_en_group: FAN_EN_GROUP_ERROR });
  const FAN_EN_HINT_IDLE = [
    '两线/三线由 EN 供电线斩波调速。',
    '风扇 A/B 任一路改成两线或三线后，两者共用同一路风扇电源，必须归入同一个组（只能同速）。'
  ];
  const FAN_EN_HINT_SHARED = [
    '风扇 A/B 当前共用同一路风扇电源（同组、同速）。',
    '两线/三线斩波调速对两者同时生效。'
  ];
  const FAN_EN_GROUP_HINT = [
    '两线/三线由固件对 EN 供电线斩波调速。',
    '同一路风扇电源上的输出只能同速，必须放在同一个组。',
    '请把风扇 A/B 改成相同频率的两线/三线，或把两者放回同一个组。'
  ];
  const OTA_LABELS = {
    authorized: '等待上传', receiving: '正在上传', uploading: '正在上传', verifying: '正在校验',
    uploaded: '上传完成', applying: '正在重启', failed: '升级未完成'
  };
  // 字节已全部发出时的固件阶段：设备正在校验并切换启动分区，中止会打断切槽，必须拒绝。
  const OTA_FLUSHING_STATES = ['verifying', 'uploaded', 'applying'];
  const state = {
    devices: new Map(), connected: null, connecting: false, disconnecting: false, config: defaultConfig(), status: null,
    pending: new Map(), listeners: new Map(), nextId: 0, scanStarted: false,
    file: null, authPending: false, wifiBusy: false, configBusy: false, savedConfig: null,
    bridgeAvailable: false, updateApiAvailable: false, wifiApiAvailable: false, systemApiAvailable: false, updateState: null,
    // 设备重启（新 APK 提供 rebootDevice/setRebootSchedule）。
    reboot: { dirty: false, busy: false, savedAt: 0, syncDone: false, confirmUntil: 0, confirmTimer: null },
    // 设备热点一键连接（新 APK 提供 connectHotspot/hotspotWifiState 桥接动作）。
    hotspotWifi: { supported: false, connecting: false, connected: false, message: '' },
    lastHotspotCheck: 0,
    // 固件来源：'local'（本机文件）或 'online'（更新中心下载后自动带入下方「固件」组件）。
    firmwareSource: null, downloadedFirmware: null,
    updateCheckPromise: null, updateReadyPromise: null, updateOperations: new Set(),
    // 每行独立加载阶段：'check' | 'download' | 'install' | 'apply' | 'defer'；互不影响。
    updateRowPhase: { apk: null, html: null, firmware: null },
    updateBusy: false, htmlChoicePending: false, htmlPromptKey: null, htmlDeferredKey: null,
    uploadedFirmwareKey: null,
    lastFirmwareVersion: null, lastCheckedFirmwareVersion: null,
    // 自动连接：页面首帧后自动扫描并连接；用户手动断开/手动扫描后本次页面会话不再自动试。
    autoConnect: false, autoConnectTarget: null, autoConnectTimer: null, autoConnectSettleTimer: null,
    autoConnectSuppressed: false, autoConnectEnabled: false,
    toastTimer: null, statusPollTimer: null, statusRequestPending: false,
    view: 'device', detail: null, detailOrigin: null, outputId: null,
    // 跟手滑动：拖动期间只改 transform，松手后要么补完、要么回弹。
    viewSlide: null, viewSlideToken: 0, copyTimers: new Map(),
    outputSetup: {}, curveGroups: [], logsText: '', logsBusy: false, otaAppLogs: [],
    // 本机记录：每个接口的满速转速与特殊接线标记（存在 outputSetup 指纹的扩展位，不写入设备配置）。
    outputRpm: {}, outputSpecial: {}, detectingOutput: null, detectMessage: '',
    // 传输阶段：idle（无传输）/ transfer（正在发送字节，可中止）/ flushing（字节已发完，设备校验并切槽，不可中止）。
    uploadPhase: 'idle', uploadCancelled: false
  };
  let thermal = null;
  const HOME_VIEW = 'device';
  const VIEWS = [HOME_VIEW, 'control', 'settings'];
  // 跟手滑动补完动画时长（ms）；回弹与导航点击共用同一套收尾，只是不播放位移动画。
  const VIEW_SWITCH_MS = 220;
  // 松手判定：位移超过面板宽度的 28%，或速度超过 0.45 px/ms 且方向一致，就补完到相邻页。
  const SWIPE_COMMIT_RATIO = 0.28;
  const SWIPE_COMMIT_VELOCITY = 0.45;
  // 滑动翻页：横向位移需明显大于纵向位移，避免与页面纵向滚动抢手势。
  const SWIPE_AXIS_LOCK = 12;
  const SWIPE_DIRECTION_RATIO = 1.5;
  // 这些元素上的拖动属于交互本身（输入、滑块、曲线编辑、3D 看板、可滚动区域、导航栏），不参与翻页。
  const SWIPE_IGNORE_SELECTOR = [
    'input', 'select', 'textarea', 'button', 'a', 'label', '[contenteditable="true"]',
    '.thermo-curve', '.curve-editor', 'svg', 'canvas', '.pcb-stage', '.logs-text', '.record-chart',
    '.select-trigger', '.select-list', 'dialog', '.tabbar', '.topbar'
  ].join(',');
  const REDUCED_MOTION_QUERY = '(prefers-reduced-motion: reduce)';
  const COPY_TEXT = '复制';
  const COPY_DONE_TEXT = '已复制';
  const COPY_FEEDBACK_MS = 2000;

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
      const timer = ['exportAppLogs', 'saveThermalJson'].includes(action) ? null : setTimeout(() => {
        state.pending.delete(id);
        reject(new Error('设备响应超时，请检查连接后重试。'));
      }, ['uploadFirmware', 'uploadDownloadedFirmware'].includes(action) ? 360000
        : action === 'connectHotspot' ? 90000
          : action === 'downloadUpdate' ? 210000
          : ['checkUpdates', 'updatePageReady'].includes(action) ? 30000
            // 原生侧连接超时 8 s + 读超时 15 s / 30 s；网页兜底再加排队与 IPC 余量。
            : action === 'fetchRecords' ? 30000
              : action === 'fetchRecord' ? 45000
                : androidConnect || ['readConfig', 'saveConfig', 'replaceThermalCurves'].includes(action) ? 120000 : 20000);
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

  function updatePageId() {
    const query = window.location?.search || '';
    for (const pair of query.replace(/^\?/, '').split('&')) {
      if (!pair) continue;
      const [rawKey, ...rawValue] = pair.split('=');
      try {
        if (decodeURIComponent(rawKey.replace(/\+/g, ' ')) === 'pageId') {
          return decodeURIComponent(rawValue.join('=').replace(/\+/g, ' '));
        }
      } catch (_) { return ''; }
    }
    return '';
  }

  function updateRequest(action, payload = {}) {
    return nativeRequest(action, { ...payload, pageId: updatePageId() });
  }

  function currentFirmwareVersion() {
    const version = state.status?.firmwareVersion;
    return typeof version === 'string' && version ? version : null;
  }

  function updatePayload(kind, artifact, force = false) {
    const payload = {
      kind,
      revision: kind === 'firmware' ? 0 : artifact.revision,
      version: artifact.version,
      firmwareVersion: currentFirmwareVersion()
    };
    if (force && kind === 'firmware') payload.force = true;
    return payload;
  }

  function updateMessage(id, text, visible = true) {
    const node = document.getElementById(id);
    node.textContent = text;
    node.hidden = !visible;
  }

  // APK / HTML 两行各自维护加载阶段；原生 checkUpdates 一次返回两边，但只重绘被点击的那一行。
  function updateRowBusy(kind) {
    return !!state.updateRowPhase[kind] || state.updateOperations.has(kind);
  }

  function applyUpdateSnapshot(updateState) {
    state.updateState = updateState && typeof updateState === 'object' ? updateState : null;
  }

  // 两行之外的公共部分：支持状态、版本区可见性与全局提示。
  function renderUpdateChrome() {
    const supported = state.updateApiAvailable;
    const ready = supported && !!state.updateState;
    document.getElementById('update-versions').hidden = !supported;
    for (const id of ['apk-check', 'html-check']) document.getElementById(id).hidden = !supported;
    if (!supported) {
      updateMessage('updates-status', state.bridgeAvailable
        ? '当前应用不支持在线更新，请升级 Android 应用后重试。'
        : '在线更新仅在支持更新桥接的 Android 应用中可用。');
      document.getElementById('online-firmware').hidden = true;
      return;
    }
    if (!ready) {
      updateMessage('updates-status', '正在读取更新状态…');
      return;
    }
    updateMessage('updates-status', state.updateState.configured === false
      ? '此版本尚未配置在线更新源。' : '已读取应用和页面版本。');
  }

  function renderUpdateState(updateState) {
    applyUpdateSnapshot(updateState);
    renderUpdateChrome();
    renderUpdateRow('apk');
    renderUpdateRow('html');
    renderHtmlUpdatePrompt();
    renderOnlineFirmware();
  }

  // 只重绘一行；另一行的 DOM 完全不碰，避免一次检查把两行一起闪一下。
  function renderUpdateRow(kind) {
    const supported = state.updateApiAvailable;
    const snapshot = state.updateState;
    const ready = supported && !!snapshot;
    // 后台状态/检查可能重绘本行：下载仍在进行时按“下载中”展示，不能退回普通动作按钮。
    const phase = state.updateRowPhase[kind] || (state.updateOperations.has(kind) ? 'download' : null);
    const checking = phase === 'check';
    const check = document.getElementById(`${kind}-check`);
    const label = document.getElementById(`${kind}-check-label`);
    const row = document.getElementById(`${kind}-update-row`);
    const current = document.getElementById(`${kind}-current-version`);
    const summary = document.getElementById(`${kind}-update-summary`);
    const message = document.getElementById(`${kind}-update-message`);
    check.hidden = !supported;
    // 本行正在检查/下载/安装时禁用本行检查按钮；另一行的按钮不受影响。
    check.disabled = !supported || !!state.updateRowPhase[kind] || state.updateOperations.has(kind);
    check.classList.toggle('is-loading', checking);
    check.setAttribute('aria-busy', String(checking));
    if (label) label.textContent = checking ? '检查中…' : kind === 'apk' ? '检查 APK 更新' : '检查页面更新';
    row?.setAttribute('aria-busy', String(!!phase));
    const loadingText = checking ? (kind === 'apk' ? '正在检查 APK 更新…' : '正在检查页面更新…')
      : phase === 'download' ? (kind === 'apk' ? '正在下载 APK…' : '正在下载页面更新…')
        : phase === 'install' ? '正在启动安装程序…'
          : phase === 'apply' ? '正在刷新页面…'
            : phase === 'defer' ? '正在安排下次打开…' : '';
    // 行尚未就绪：保留占位文案，不展示动作按钮。
    if (!ready) {
      current.textContent = kind === 'apk' ? '当前版本 —' : '当前页面 —';
      summary.textContent = loadingText || (supported ? '正在读取更新状态…' : '');
      if (kind === 'apk') {
        document.getElementById('apk-download').hidden = true;
        document.getElementById('apk-install').hidden = true;
      } else {
        document.getElementById('html-update-actions').hidden = true;
      }
      return;
    }
    current.textContent = kind === 'apk'
      ? `当前版本 ${snapshot.apkVersion || '—'}（${snapshot.apkCode ?? '—'}）`
      : `当前页面 ${snapshot.htmlVersion || '—'}（修订 ${snapshot.htmlRevision ?? '—'}）`;
    const artifact = snapshot[kind] || null;
    if (kind === 'apk') {
      const download = document.getElementById('apk-download');
      const install = document.getElementById('apk-install');
      if (loadingText) {
        summary.textContent = loadingText;
        // 下载/检查期间收起动作按钮：完成后再按 downloaded 状态显示“下载”或“安装”。
        download.hidden = true;
        install.hidden = true;
        download.disabled = true;
        install.disabled = true;
        return;
      }
      if (!artifact) {
        summary.textContent = '当前没有可用更新。';
        download.hidden = true;
        install.hidden = true;
        message.hidden = true;
        return;
      }
      const compatible = artifact.compatible === true;
      const downloaded = artifact.downloaded === true;
      const size = Number.isFinite(Number(artifact.size)) ? ` · ${(artifact.size / 1024).toFixed(1)} KiB` : '';
      summary.textContent = !compatible
        ? `发现 ${artifact.version}，与当前版本或设备不兼容。`
        : downloaded ? `版本 ${artifact.version}${size} · 已下载`
          : `发现版本 ${artifact.version}${size} · 可更新`;
      download.hidden = downloaded || !compatible;
      download.disabled = updateRowBusy(kind);
      install.hidden = !downloaded || !compatible;
      install.disabled = updateRowBusy(kind);
      return;
    }
    // HTML 行：动作按钮是否出现由 renderHtmlUpdatePrompt 统一决定，这里只负责加载态与禁用。
    if (loadingText) {
      summary.textContent = loadingText;
      for (const id of ['html-update-apply', 'html-update-defer']) document.getElementById(id).disabled = true;
      return;
    }
    if (!artifact) {
      summary.textContent = '当前没有可用更新。';
      for (const id of ['html-update-apply', 'html-update-defer']) document.getElementById(id).disabled = true;
      message.hidden = true;
      return;
    }
    const compatible = artifact.compatible === true;
    const downloaded = artifact.downloaded === true;
    const size = Number.isFinite(Number(artifact.size)) ? ` · ${(artifact.size / 1024).toFixed(1)} KiB` : '';
    // 页面可能只递增修订号而版本名不变（例如本次 HTML-only 修复），摘要里带上修订号避免“同版本可更新”的困惑。
    const revision = Number.isFinite(Number(artifact.revision)) ? `（修订 ${artifact.revision}）` : '';
    summary.textContent = !compatible
      ? `发现 ${artifact.version}${revision}，与当前版本或设备不兼容。`
      : downloaded ? `版本 ${artifact.version}${revision}${size} · 已下载`
        : `发现版本 ${artifact.version}${revision}${size} · 可更新`;
  }

  function pendingHtmlUpdateKey() {
    const html = state.updateState?.html;
    return html?.compatible === true && html.downloaded === true ? `${html.version}:${html.revision}` : null;
  }

  function renderHtmlUpdatePrompt() {
    const key = pendingHtmlUpdateKey();
    const pending = key !== null && key !== state.htmlDeferredKey;
    const busy = state.updateBusy || state.updateOperations.size > 0 || state.htmlChoicePending || state.authPending;
    const dialog = document.getElementById('html-update-dialog');
    document.getElementById('html-update-actions').hidden = !pending;
    for (const source of ['update', 'banner', 'dialog']) {
      document.getElementById(`html-${source}-apply`).disabled = busy;
      document.getElementById(`html-${source}-defer`).disabled = busy;
    }
    if (!pending && dialog.open) dialog.close();
    if (pending && !busy && key !== state.htmlPromptKey) {
      state.htmlPromptKey = key;
      setHtmlUpdateMessage('');
      // 较旧的 WebView，或用户用返回键关闭弹窗时，仍保留可操作的提示。
      try { dialog.showModal?.(); } catch (_) { /* 使用页面提示。 */ }
    }
    document.getElementById('html-update-banner').hidden = !pending || !!dialog.open;
  }

  function setHtmlUpdateMessage(text) {
    for (const source of ['update', 'banner', 'dialog']) {
      updateMessage(`html-${source}-message`, text, !!text);
    }
  }

  function renderOnlineFirmware() {
    const section = document.getElementById('online-firmware');
    const supported = state.updateApiAvailable;
    section.hidden = !supported;
    const connectedVersion = currentFirmwareVersion();
    const artifact = state.updateState?.firmware;
    const checking = state.updateBusy;
    const downloading = state.updateOperations.has('firmware');
    document.getElementById('online-firmware-current').textContent =
      `当前设备版本 ${connectedVersion || '等待蓝牙状态'}`;
    const check = document.getElementById('firmware-check');
    check.disabled = !supported || !state.connected || !connectedVersion || checking || downloading || state.authPending;
    const download = document.getElementById('firmware-download');
    const redownload = document.getElementById('firmware-redownload');
    const message = document.getElementById('firmware-update-message');
    if (!artifact) {
      document.getElementById('online-firmware-summary').textContent = connectedVersion
        ? '尚未查询在线固件。' : '连接设备并读取 BLE 状态后，才能按设备版本检查兼容固件。';
      download.hidden = true;
      redownload.hidden = true;
      // 在线固件记录消失时，不能把它的文件继续留在「固件」组件里。
      if (state.firmwareSource === 'online') clearFirmwareSelection();
    } else {
      const compatible = artifact.compatible === true;
      const downloaded = artifact.downloaded === true;
      const key = `${artifact.version}:0`;
      const uploaded = state.uploadedFirmwareKey === key;
      const size = Number.isFinite(Number(artifact.size)) ? ` · ${(artifact.size / 1024).toFixed(1)} KiB` : '';
      document.getElementById('online-firmware-summary').textContent = !compatible
        ? `固件 ${artifact.version} 不适用于当前设备版本。`
        : downloaded ? `固件 ${artifact.version}${size} · 已下载`
          : `发现固件 ${artifact.version}${size} · 修订 0`;
      download.hidden = downloaded || !compatible;
      download.disabled = checking || downloading || state.authPending || !compatible;
      redownload.hidden = !downloaded || !compatible;
      redownload.disabled = checking || downloading || state.authPending || !compatible;
      if (uploaded) updateMessage('firmware-update-message', '此版本已上传，请重新连接设备并核对固件版本。');
      else if (downloaded) updateMessage('firmware-update-message', '在线固件已下载到手机，可在下方「固件」中点「上传固件」继续。');
      // App 重启后已下载记录仍在：自动填回「固件」组件，避免只有“已下载”却无处上传/无法重下。
      if (downloaded && compatible && !uploaded && state.firmwareSource !== 'local' &&
          state.file?.version !== artifact.version) {
        selectOnlineFirmware(artifact);
      }
      if (!downloaded && state.firmwareSource === 'online') clearFirmwareSelection();
    }
    if (!connectedVersion && !artifact) check.disabled = true;
  }

  // APK / HTML / 固件各自的下载进度都放在自己那一行内，不再共用面板底部进度区，
  // 否则下载 APK 时进度条会显示在 HTML 行下面，看起来像 HTML 的进度。
  function updateProgressPrefix(kind) {
    return kind === 'firmware' ? 'firmware-update' : `${kind}-update`;
  }

  function renderUpdateProgress(kind, value) {
    if (!state.updateOperations.has(kind)) return;
    const percent = Math.max(0, Math.min(100, Number(value?.percent) || 0));
    const prefix = updateProgressPrefix(kind);
    document.getElementById(`${prefix}-progress-wrap`).hidden = false;
    document.getElementById(`${prefix}-progress`).value = percent;
    document.getElementById(`${prefix}-progress-value`).textContent = `${Math.round(percent)}%`;
    document.getElementById(`${prefix}-progress-label`).textContent =
      kind === 'firmware' ? '正在下载固件' : kind === 'apk' ? '正在下载 APK' : '正在下载 HTML';
  }

  function hideUpdateProgress(kind) {
    const wrap = document.getElementById(`${updateProgressPrefix(kind)}-progress-wrap`);
    if (wrap) wrap.hidden = true;
  }

  async function startOnlineUpdates() {
    if (!state.updateApiAvailable) return;
    state.updateReadyPromise = updateRequest('updatePageReady');
    try {
      const result = await state.updateReadyPromise;
      state.lastCheckedFirmwareVersion = currentFirmwareVersion();
      renderUpdateState(result);
      await downloadAvailableUpdates(result);
    } catch (error) {
      updateMessage('updates-status', `更新检查失败：${error.message}`);
    }
  }

  // kind 为 null 表示后台/全局检查（两行都进入加载）；点击某行的“检查”只挂起该行。
  async function checkOnlineUpdates(kind = null) {
    if (!state.updateApiAvailable) return null;
    const rows = kind ? [kind] : ['apk', 'html'];
    if (state.updateCheckPromise) {
      // 已有一次原生检查在飞：本次点击只把这行加入等待，不再发第二次请求，另一行保持原样。
      if (!kind) return state.updateCheckPromise;
      state.updateRowPhase[kind] = 'check';
      renderUpdateRow(kind);
      try { await state.updateCheckPromise; } catch (_) { /* 发起者已提示错误。 */ }
      if (state.updateRowPhase[kind] === 'check') {
        state.updateRowPhase[kind] = null;
        renderUpdateRow(kind);
      }
      return null;
    }
    state.updateBusy = true;
    // 正在下载的行保持“下载中”，不能被这次检查覆盖成加载态或普通动作按钮。
    for (const row of rows) if (!state.updateOperations.has(row)) state.updateRowPhase[row] = 'check';
    for (const row of rows) renderUpdateRow(row);
    state.updateCheckPromise = (async () => {
      try {
        const firmwareVersion = currentFirmwareVersion();
        const result = await updateRequest('checkUpdates', { firmwareVersion });
        state.lastCheckedFirmwareVersion = firmwareVersion;
        applyUpdateSnapshot(result);
        renderUpdateChrome();
        for (const row of rows) state.updateRowPhase[row] = null;
        for (const row of rows) renderUpdateRow(row);
        // 点 APK 检查时不碰 HTML 行的动作区；只有全局检查或 HTML 行自己点击才刷新提示。
        if (!kind || kind === 'html') renderHtmlUpdatePrompt();
        renderOnlineFirmware();
        // 点击单行检查时只自动下载该行的更新，另一行保持既有显示。
        void downloadAvailableUpdates(result, kind ? [kind] : ['apk', 'html']);
        return result;
      } catch (error) {
        for (const row of rows) {
          state.updateRowPhase[row] = null;
          updateMessage(`${row}-update-message`, `检查更新失败：${error.message}`);
          renderUpdateRow(row);
        }
        updateMessage('updates-status', `更新检查失败：${error.message}`);
        throw error;
      } finally {
        state.updateBusy = false;
        state.updateCheckPromise = null;
        for (const row of rows) {
          // 只清掉本行的“检查中”；自动下载可能已经把该行切到“下载中”，不能覆盖。
          if (state.updateRowPhase[row] === 'check') state.updateRowPhase[row] = null;
          renderUpdateRow(row);
        }
        if (!kind || kind === 'html') renderHtmlUpdatePrompt();
        renderOnlineFirmware();
        updateNetworkAvailability();
      }
    })();
    return state.updateCheckPromise;
  }

  async function downloadAvailableUpdates(snapshot, kinds = ['apk', 'html']) {
    // APK 自带页面资源；独立 HTML 仍单独下载，用户不安装 APK 时也能更新页面。
    for (const kind of kinds) {
      const artifact = state.updateState?.[kind] || snapshot?.[kind];
      if (artifact?.compatible === true && artifact.downloaded !== true) {
        await downloadOnlineUpdate(kind, artifact);
      }
    }
    const firmwareVersion = currentFirmwareVersion();
    if (firmwareVersion && firmwareVersion !== state.lastCheckedFirmwareVersion && !state.updateBusy) {
      try { await checkOnlineUpdates(); } catch (_) { /* 页面可由用户或下次前台事件重试。 */ }
    }
  }

  async function refreshUpdateState() {
    if (!state.updateApiAvailable) return;
    try {
      await state.updateReadyPromise;
      const result = await updateRequest('getUpdateState', { firmwareVersion: currentFirmwareVersion() });
      renderUpdateState(result);
    } catch (_) { /* 在线检查会报告具体错误。 */ }
  }

  async function downloadOnlineUpdate(kind, artifact, force = false) {
    if (!state.updateApiAvailable || state.updateOperations.has(kind) || !artifact?.compatible) return;
    if (kind === 'firmware' && !currentFirmwareVersion()) {
      updateMessage('firmware-update-message', '请先连接设备并读取 BLE 固件版本。');
      return;
    }
    const rowKind = kind === 'apk' || kind === 'html' ? kind : null;
    state.updateOperations.add(kind);
    state.updateRowPhase[kind] = 'download';
    const messageId = kind === 'firmware' ? 'firmware-update-message' : `${kind}-update-message`;
    updateMessage(messageId, '', false);
    if (rowKind) renderUpdateRow(rowKind);
    if (kind !== 'apk') renderHtmlUpdatePrompt();
    renderOnlineFirmware();
    renderUpdateProgress(kind, { percent: 0 });
    try {
      const result = await updateRequest('downloadUpdate', updatePayload(kind, artifact, force));
      applyUpdateSnapshot(result);
      renderUpdateChrome();
      if (rowKind) renderUpdateRow(rowKind);
      if (kind !== 'apk') renderHtmlUpdatePrompt();
      renderOnlineFirmware();
      const downloaded = result?.[kind]?.downloaded === true;
      if (downloaded && kind === 'firmware') {
        updateMessage('firmware-update-message', '固件已安全下载到手机。可在下方「固件」中点「上传固件」继续；无需保持外网。');
        // 下载完成的在线固件直接带入下方「固件」文件组件，用户点一次上传即可。
        selectOnlineFirmware(result.firmware);
      }
      showToast(kind === 'html' ? '页面更新已下载' : kind === 'apk' ? 'APK 已下载，请到更新中心安装' : '固件已下载');
    } catch (error) {
      updateMessage(messageId, `下载失败：${error.message}`);
      if (rowKind) renderUpdateRow(rowKind);
    } finally {
      state.updateOperations.delete(kind);
      state.updateRowPhase[kind] = null;
      hideUpdateProgress(kind);
      if (rowKind) renderUpdateRow(rowKind);
      if (kind !== 'apk') renderHtmlUpdatePrompt();
      renderOnlineFirmware();
      updateNetworkAvailability();
    }
  }

  async function installDownloadedApk() {
    if (!state.updateApiAvailable || state.updateOperations.has('apk') || state.updateRowPhase.apk) return;
    state.updateRowPhase.apk = 'install';
    renderUpdateRow('apk');
    try {
      const result = await updateRequest('installDownloadedApk');
      updateMessage('apk-update-message', result?.permissionRequired
        ? '请在系统设置中允许此应用安装未知来源应用，返回后再次点击“安装 APK”。'
        : '已打开系统安装程序，请按提示完成安装。');
    } catch (error) { updateMessage('apk-update-message', `无法启动安装：${error.message}`); }
    finally {
      state.updateRowPhase.apk = null;
      renderUpdateRow('apk');
    }
  }

  async function chooseHtmlUpdate(action) {
    const key = pendingHtmlUpdateKey();
    if (!key || key === state.htmlDeferredKey || state.htmlChoicePending || state.authPending ||
        state.updateBusy || state.updateOperations.size || state.updateRowPhase.html) return;
    const defer = action === 'deferHtmlUpdate';
    state.htmlChoicePending = true;
    state.updateRowPhase.html = defer ? 'defer' : 'apply';
    renderHtmlUpdatePrompt();
    renderUpdateRow('html');
    setHtmlUpdateMessage('');
    try {
      const result = await updateRequest(action);
      if (defer) {
        if (result?.pending === false) throw new Error('没有可应用的 HTML 更新。');
        state.htmlDeferredKey = key;
        state.htmlChoicePending = false;
        state.updateRowPhase.html = null;
        renderHtmlUpdatePrompt();
        renderUpdateRow('html');
        setHtmlUpdateMessage('已安排在下次打开时应用页面更新。');
        showToast('将在下次打开时更新页面');
      } else {
        // 原生切换页面；保持本行加载态，直到页面被替换。
        setHtmlUpdateMessage('正在刷新页面…');
        renderUpdateRow('html');
      }
    } catch (error) {
      state.htmlChoicePending = false;
      state.updateRowPhase.html = null;
      renderHtmlUpdatePrompt();
      renderUpdateRow('html');
      setHtmlUpdateMessage(`无法${defer ? '安排' : '应用'}页面更新：${error.message}`);
    }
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

  // 复制热点凭据：优先走原生桥接动作 copyToClipboard。
  // WebView 在 file:// 或非安全上下文里 navigator.clipboard 常常不可用，因此它只作为回退
  // （旧版 Android 壳没有该动作、或 iOS 壳未实现时会落到这里）；两者都不可用时按钮保持禁用。
  function nativeClipboardAvailable() { return typeof window.AndroidBridge?.invoke === 'function'; }

  function webClipboardAvailable() {
    return typeof navigator !== 'undefined' && !!navigator.clipboard &&
      typeof navigator.clipboard.writeText === 'function';
  }

  function copyAvailable() { return nativeClipboardAvailable() || webClipboardAvailable(); }

  async function copyText(text) {
    if (nativeClipboardAvailable()) {
      try { await nativeRequest('copyToClipboard', { text }); return; }
      catch (error) { if (!webClipboardAvailable()) throw error; }
    }
    if (webClipboardAvailable()) { await navigator.clipboard.writeText(text); return; }
    throw new Error('当前环境不支持自动复制，请长按选择文本手动复制。');
  }

  // 按钮短暂显示"已复制"，2 秒后复原；状态回读（轮询）不会打断这段反馈。
  function markCopyFeedback(button) {
    const previous = state.copyTimers.get(button.id);
    if (previous) clearTimeout(previous);
    button.textContent = COPY_DONE_TEXT;
    button.dataset.copied = 'true';
    state.copyTimers.set(button.id, setTimeout(() => {
      state.copyTimers.delete(button.id);
      button.textContent = COPY_TEXT;
      delete button.dataset.copied;
    }, COPY_FEEDBACK_MS));
  }

  function resetCopyFeedback(button) {
    const timer = state.copyTimers.get(button.id);
    if (timer) clearTimeout(timer);
    state.copyTimers.delete(button.id);
    button.textContent = COPY_TEXT;
    delete button.dataset.copied;
  }

  async function copyCredential(button) {
    const source = document.getElementById(button.dataset.copyTarget);
    const text = source?.textContent?.trim() || '';
    if (!text || text === '—' || button.disabled) return;
    // 先给即时反馈：原生回执通常很快，但旧壳回退 navigator.clipboard 时可能略慢。
    markCopyFeedback(button);
    try {
      await copyText(text);
    } catch (error) {
      resetCopyFeedback(button);
      showError(error.message);
    }
  }

  // 尊重系统"减少动态效果"设置：为真时视图直接切换，不播放过渡。
  function prefersReducedMotion() {
    try { return typeof window.matchMedia === 'function' && window.matchMedia(REDUCED_MOTION_QUERY).matches; }
    catch (_) { return false; }
  }

  // ———— 跟手滑动与视图收尾 ————
  // 松手后的补完/回弹只用 CSS transition 改 transform；真正切状态放在同一帧的收尾函数里完成，
  // 先给 <main> 加 .view-settling（过渡与淡入全部关闭），再清 transform/定位、切 hidden，避免闪屏。

  const VIEW_SETTLE_CLASS = 'view-settling';
  const VIEW_SLIDING_CLASS = 'view-sliding';
  const VIEW_DRAGGING_CLASS = 'view-dragging';
  const VIEW_INLINE_PROPERTIES = ['transform', 'transition', 'position', 'top', 'left', 'width', 'zIndex', 'pointerEvents', 'willChange'];

  function viewPanel(view) { return document.getElementById(`view-${view}`); }

  function clearViewPanelStyles(panel) {
    if (!panel?.style) return;
    for (const property of VIEW_INLINE_PROPERTIES) panel.style[property] = '';
  }

  // ———— 底部导航激活态跟手 ————
  // 拖动时按进度在“当前页 → 目标页”之间插值标签背景与文字色；底栏自身不位移。
  const TAB_ACTIVE_BG = [150, 235, 196];
  const TAB_ACTIVE_ALPHA = 0.122;
  const TAB_ACTIVE_TEXT = [141, 233, 191];
  const TAB_IDLE_TEXT = [162, 178, 188];

  function tabMix(from, to, ratio) {
    return Math.round(from + (to - from) * ratio);
  }

  function styleTabProgress(tab, progress) {
    if (!tab?.style) return;
    const ratio = Math.max(0, Math.min(1, progress));
    tab.style.backgroundColor = ratio > 0
      ? `rgba(${TAB_ACTIVE_BG.join(',')},${(TAB_ACTIVE_ALPHA * ratio).toFixed(4)})` : '';
    tab.style.color = `rgb(${tabMix(TAB_IDLE_TEXT[0], TAB_ACTIVE_TEXT[0], ratio)},` +
      `${tabMix(TAB_IDLE_TEXT[1], TAB_ACTIVE_TEXT[1], ratio)},${tabMix(TAB_IDLE_TEXT[2], TAB_ACTIVE_TEXT[2], ratio)})`;
    tab.style.boxShadow = ratio > 0 ? `inset 0 0 0 1px rgba(150,235,196,${(0.1 * ratio).toFixed(3)})` : '';
  }

  function setNavDragProgress(progress, fromView, toView) {
    document.getElementById('tabbar')?.classList?.add('nav-dragging');
    for (const view of VIEWS) {
      const tab = document.getElementById(`tab-${view}`);
      if (!tab?.style) continue;
      if (view === fromView) styleTabProgress(tab, 1 - progress);
      else if (view === toView) styleTabProgress(tab, progress);
      else {
        tab.style.backgroundColor = '';
        tab.style.color = '';
        tab.style.boxShadow = '';
      }
    }
  }

  function clearNavDragStyles() {
    document.getElementById('tabbar')?.classList?.remove('nav-dragging');
    for (const view of VIEWS) {
      const tab = document.getElementById(`tab-${view}`);
      if (!tab?.style) continue;
      tab.style.backgroundColor = '';
      tab.style.color = '';
      tab.style.boxShadow = '';
    }
  }

  // 把当前视图留在文档流中，把目标视图绝对定位到完全相同的位置；拖动期间两页同时可见。
  function beginViewSlide(target, direction) {
    const previous = state.view;
    const from = viewPanel(previous);
    const to = viewPanel(target);
    const surface = document.getElementById('top');
    if (!from || !to || !surface) return null;
    const fromRect = from.getBoundingClientRect();
    const surfaceRect = surface.getBoundingClientRect();
    const width = Math.max(1, Math.round(fromRect.width));
    to.hidden = false;
    if (to.style) {
      to.style.position = 'absolute';
      to.style.top = `${Math.round(fromRect.top - surfaceRect.top)}px`;
      to.style.left = `${Math.round(fromRect.left - surfaceRect.left)}px`;
      to.style.width = `${width}px`;
      to.style.transition = 'none';
    }
    if (from.style) from.style.transition = 'none';
    from.classList.add(VIEW_SLIDING_CLASS);
    to.classList.add(VIEW_SLIDING_CLASS);
    surface.classList.add(VIEW_DRAGGING_CLASS);
    // direction > 0 表示下一视图从右侧进入，delta 是其初始横向偏移。
    return { token: ++state.viewSlideToken, target, fromView: previous, from, to, width, delta: direction > 0 ? width : -width, timer: null, done: false };
  }

  function offsetViewSlide(slide, offset) {
    if (!slide || slide.done) return;
    if (slide.from.style) slide.from.style.transform = `translate3d(${offset}px,0,0)`;
    if (slide.to.style) slide.to.style.transform = `translate3d(${offset + slide.delta}px,0,0)`;
    setNavDragProgress(Math.min(1, Math.abs(offset) / Math.max(1, slide.width)), slide.fromView, slide.target);
  }

  // 同一帧收尾：清 transform/定位、切换 hidden、恢复导航状态。先加“无动画”类，再清理。
  function finishViewSlide(slide, target, options = {}) {
    if (!slide || slide.done) return;
    slide.done = true;
    state.viewSlide = null;
    if (slide.timer != null) clearTimeout(slide.timer);
    const surface = document.getElementById('top');
    surface.classList.add(VIEW_SETTLE_CLASS);
    surface.classList.remove(VIEW_DRAGGING_CLASS);
    clearNavDragStyles();
    clearViewPanelStyles(slide.from);
    clearViewPanelStyles(slide.to);
    for (const panel of [slide.from, slide.to]) panel.classList.remove(VIEW_SLIDING_CLASS);
    if (target) applyViewState(target, options);
    else for (const view of VIEWS) viewPanel(view).hidden = view !== state.view;
    // 强制同一帧完成样式计算，再移除“无动画”类，避免清理动作被 transition 捕捉到而闪屏。
    void surface.offsetWidth;
    surface.classList.remove(VIEW_SETTLE_CLASS);
  }

  function restoreViewStyles() {
    clearNavDragStyles();
    const surface = document.getElementById('top');
    surface?.classList.remove(VIEW_SETTLE_CLASS, VIEW_DRAGGING_CLASS);
    for (const view of VIEWS) {
      const panel = viewPanel(view);
      clearViewPanelStyles(panel);
      panel.classList.remove(VIEW_SLIDING_CLASS);
      panel.hidden = view !== state.view;
      // 补完动画可能已提前把激活态指向目标页；取消/回退时恢复成真实状态。
      document.getElementById(`tab-${view}`)?.setAttribute?.('aria-selected', String(view === state.view));
    }
  }

  function cancelViewSlide() {
    const slide = state.viewSlide;
    if (!slide) return;
    slide.done = true;
    state.viewSlide = null;
    if (slide.timer != null) clearTimeout(slide.timer);
    restoreViewStyles();
  }

  // 补完到相邻页：先播完位移动画，再在同一帧收尾切状态。
  function commitViewSlide(slide, options = {}) {
    if (!slide || slide.done) return;
    const token = slide.token;
    // 松手补完时激活态直接朝目标页过渡（页面还在补位时标签已向右滑）。
    for (const view of VIEWS) document.getElementById(`tab-${view}`)?.setAttribute?.('aria-selected', String(view === slide.target));
    clearNavDragStyles();
    const easing = `transform ${VIEW_SWITCH_MS}ms cubic-bezier(.22,.61,.36,1)`;
    if (slide.from.style) slide.from.style.transition = easing;
    if (slide.to.style) slide.to.style.transition = easing;
    void slide.from.offsetWidth;
    if (slide.from.style) slide.from.style.transform = `translate3d(${-slide.delta}px,0,0)`;
    if (slide.to.style) slide.to.style.transform = 'translate3d(0,0,0)';
    const finish = () => {
      if (token !== state.viewSlideToken || slide.done) return;
      finishViewSlide(slide, slide.target, options);
    };
    slide.timer = setTimeout(finish, VIEW_SWITCH_MS + 50);
    slide.to.addEventListener?.('transitionend', function onEnd(event) {
      if (event?.target !== slide.to || event?.propertyName !== 'transform') return;
      slide.to.removeEventListener?.('transitionend', onEnd);
      finish();
    });
  }

  // 未达阈值：回弹到原位，不切换视图，导航高亮与状态都不变。
  function springBackViewSlide(slide) {
    if (!slide || slide.done) return;
    const token = slide.token;
    // 激活态按 CSS 过渡回当前页（不切换状态）。
    clearNavDragStyles();
    const easing = `transform ${VIEW_SWITCH_MS}ms cubic-bezier(.22,.61,.36,1)`;
    if (slide.from.style) slide.from.style.transition = easing;
    if (slide.to.style) slide.to.style.transition = easing;
    void slide.from.offsetWidth;
    if (slide.from.style) slide.from.style.transform = 'translate3d(0,0,0)';
    if (slide.to.style) slide.to.style.transform = `translate3d(${slide.delta}px,0,0)`;
    const finish = () => {
      if (token !== state.viewSlideToken || slide.done) return;
      finishViewSlide(slide, null);
    };
    slide.timer = setTimeout(finish, VIEW_SWITCH_MS + 50);
    slide.from.addEventListener?.('transitionend', function onEnd(event) {
      if (event?.target !== slide.from || event?.propertyName !== 'transform') return;
      slide.from.removeEventListener?.('transitionend', onEnd);
      finish();
    });
  }

  // 真正切换状态与 DOM（不播放动画）。detail 页与根视图共用；调用方负责清理过渡样式。
  function applyViewState(target, options = {}) {
    clearError();
    const detail = options.detail && document.querySelector(`#view-${target} [data-detail="${options.detail}"]`);
    const leavingThermal = state.detail === 'thermal';
    const leavingOta = state.detail === 'ota';
    state.view = target;
    state.detail = detail?.dataset.detail || null;
    if (leavingThermal && state.detail !== 'thermal') thermal?.leave();
    // 离开固件升级页就释放 App 申请的热点网络，避免手机一直停在无外网的设备 Wi-Fi 上。
    if (leavingOta && state.detail !== 'ota') void releaseHotspotWifi();
    state.detailOrigin = detail ? options.origin || null : null;
    for (const view of VIEWS) {
      const panel = viewPanel(view);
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
    // 更新卡片常驻设置页：进入设置页或打开固件升级时都刷新一次版本快照。
    if (state.updateApiAvailable && !state.updateBusy && (target === 'settings' || state.detail === 'ota')) {
      void refreshUpdateState();
    }
    // 自定义下拉的显示只在需要时同步（原生 select 可能被其他模块改写）；换页时收起未关闭的浮层。
    closeAllCustomSelects();
    syncRegisteredSelects();
    detail?.focus({ preventScroll: true });
    window.scrollTo({ top: 0, behavior: 'auto' });
    updateConfigAvailability();
    updateNetworkAvailability();
    if (state.detail === 'ota' && state.wifiApiAvailable) void refreshHotspotWifiState();
    if (state.detail === 'thermal') thermal?.enter();
    if (state.detail === 'curves') thermal?.onCurvesEnter?.();
  }

  // 返回二级页面的入口时恢复原来的焦点和滚动位置。
  // 导航按钮、home 链接与 drag 补完都走 applyViewState/收尾这一套。
  function showView(name, options = {}) {
    const target = VIEWS.includes(name) ? name : HOME_VIEW;
    cancelViewSlide();
    applyViewState(target, options);
    // 直接切换没有位移动画，但仍走同一收尾，清掉可能残留的 transform/类。
    restoreViewStyles();
  }

  function openDetail(button, view, detail, output) {
    const origin = {
      view: state.view, detail: state.detail, output: state.outputId, previousOrigin: state.detailOrigin,
      button, scrollY: window.scrollY
    };
    showView(view, { detail, output, origin });
  }

  function back() {
    if (state.detail) {
      const origin = state.detailOrigin;
      showView(origin?.view || state.view, { detail: origin?.detail, output: origin?.output, origin: origin?.previousOrigin });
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
    renderRebootPanel();
  }

  function updateConfigAvailability() {
    const ready = !!(state.connected && state.savedConfig && !state.configBusy && !state.authPending &&
      !state.disconnecting && !state.detectingOutput && !thermal?.hasTemporaryControl());
    const outputCount = configuredOutputs().length;
    const hasOutputs = outputCount > 0;
    document.getElementById('save-config-button').disabled = !ready;
    document.getElementById('save-config-button-bottom').disabled = !ready || !state.outputId;
    document.getElementById('save-curves-button').disabled = !ready || !hasOutputs;
    document.getElementById('add-group-button').disabled = !ready || !hasOutputs || state.curveGroups.length >= outputCount;
    document.getElementById('read-config-button').disabled = state.configBusy || state.authPending || state.disconnecting;
    const empty = document.getElementById('curves-empty');
    empty.hidden = hasOutputs;
    empty.textContent = !state.connected ? '请先连接设备。'
      : !state.savedConfig ? '正在等待读取设备配置。' : '请返回调速，选择一个接口并保存接线设置。';
    document.getElementById('config-hint').hidden = !hasOutputs;
    // 共用 FAN_EN 的分组约束提示随草稿（接线模式 + 当前分组）实时更新。
    updateFanEnHint();
    syncDetectControls?.();
    thermal?.render();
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

  // 设备热点 Wi-Fi：凭据只在 AP 已启动且固件回传 SSID/8 位密码时可用。
  function hotspotCredentials() {
    const wifi = hotspotState();
    if (!wifi || wifi.enabled !== true || wifi.apActive !== true || wifi.error) return null;
    if (typeof wifi.ssid !== 'string' || !wifi.ssid) return null;
    if (typeof wifi.password !== 'string' || !/^\d{8}$/.test(wifi.password)) return null;
    return { ssid: wifi.ssid, password: wifi.password, ipv4: validIPv4(wifi.apIpv4) ? wifi.apIpv4 : null };
  }

  function renderHotspotWifi() {
    const section = document.getElementById('hotspot-wifi');
    const credentials = hotspotCredentials();
    const available = !!state.connected && !!credentials;
    section.hidden = !available;
    if (!available) return;
    const supported = state.wifiApiAvailable;
    const busy = state.hotspotWifi.connecting;
    const connected = state.hotspotWifi.connected;
    document.getElementById('hotspot-wifi-ssid').textContent = credentials.ssid;
    const stateLabel = document.getElementById('hotspot-wifi-state');
    stateLabel.textContent = !supported ? '需手动连接'
      : busy ? '连接中…' : connected ? '已连接' : '未连接';
    const button = document.getElementById('hotspot-wifi-connect');
    button.disabled = !supported || busy || state.authPending || state.disconnecting || state.wifiBusy;
    button.hidden = !supported;
    button.textContent = busy ? '正在连接…' : connected ? '重新连接' : '连接热点';
    const fallback = supported && !busy && !connected && !!state.hotspotWifi.message;
    document.getElementById('hotspot-wifi-actions').hidden = !fallback;
    const text = !supported
      ? '当前应用版本不支持自动连接；请用下方名称和密码在系统 Wi-Fi 设置中手动连接。'
      : state.hotspotWifi.message;
    const message = document.getElementById('hotspot-wifi-message');
    message.textContent = text;
    message.hidden = !text;
  }

  async function connectHotspotWifi() {
    const credentials = hotspotCredentials();
    if (!credentials) { showError('请先开启设备热点并等待凭据生效。'); return; }
    if (!state.wifiApiAvailable) { showError('当前应用版本不支持自动连接热点。'); return; }
    if (state.hotspotWifi.connecting) return;
    clearError();
    state.hotspotWifi.connecting = true;
    state.hotspotWifi.message = '';
    updateNetworkAvailability();
    try {
      await nativeRequest('connectHotspot', { ssid: credentials.ssid, password: credentials.password, ipv4: credentials.ipv4 || '' });
      state.hotspotWifi.connected = true;
      state.hotspotWifi.message = '已连接设备热点，可以下载或上传固件。';
      showToast('已连接设备热点');
    } catch (error) {
      state.hotspotWifi.connected = false;
      state.hotspotWifi.message = `自动连接失败：${error.message}`;
    } finally {
      state.hotspotWifi.connecting = false;
      updateNetworkAvailability();
    }
  }

  async function refreshHotspotWifiState(force = false) {
    const credentials = hotspotCredentials();
    if (!state.wifiApiAvailable || !state.connected || !credentials) return;
    const now = Date.now();
    if (!force && now - state.lastHotspotCheck < 5000) return;
    state.lastHotspotCheck = now;
    try {
      const result = await nativeRequest('hotspotWifiState', { ipv4: credentials.ipv4 || '' });
      if (!state.connected) return;
      const connected = result?.connected === true;
      if (connected !== state.hotspotWifi.connected) {
        state.hotspotWifi.connected = connected;
        if (!connected && state.hotspotWifi.message.startsWith('已连接')) state.hotspotWifi.message = '';
        updateNetworkAvailability();
      }
    } catch (_) { /* 旧壳/权限不足时保持手动方式，不打断页面。 */ }
  }

  async function releaseHotspotWifi() {
    const wasActive = state.hotspotWifi.connected || state.hotspotWifi.connecting;
    state.hotspotWifi.connected = false;
    state.hotspotWifi.connecting = false;
    if (state.hotspotWifi.message.startsWith('已连接')) state.hotspotWifi.message = '';
    if (!state.wifiApiAvailable || !wasActive) return;
    try { await nativeRequest('disconnectHotspot'); } catch (_) { /* 忽略释放失败 */ }
  }

  // ———— 设备重启：立即重启 + 每天/每周定时重启 ————
  const REBOOT_WEEKDAYS = ['一', '二', '三', '四', '五', '六', '日'];

  function rebootStatus() {
    return state.status?.reboot || null;
  }

  function parseRebootTime(value) {
    const match = /^(\d{1,2}):(\d{2})$/.exec(String(value || '').trim());
    if (!match) return null;
    const hour = Number(match[1]);
    const minute = Number(match[2]);
    return hour >= 0 && hour <= 23 && minute >= 0 && minute <= 59 ? { hour, minute } : null;
  }

  // 用手机本地时间算“距下一次应重启”的秒数；0=周一…6=周日。
  function rebootDelaySeconds(mode, weekday, hour, minute) {
    const now = new Date();
    const next = new Date(now.getFullYear(), now.getMonth(), now.getDate(), hour, minute, 0, 0);
    if (mode === 'weekly') {
      const target = (Number(weekday) + 1) % 7; // JS getDay: 0=周日
      next.setDate(next.getDate() + ((target - now.getDay() + 7) % 7));
      if (next <= now) next.setDate(next.getDate() + 7);
    } else if (next <= now) {
      next.setDate(next.getDate() + 1);
    }
    return Math.max(1, Math.round((next.getTime() - now.getTime()) / 1000));
  }

  function rebootTimeText(mode, weekday, hour, minute) {
    const hh = String(hour).padStart(2, '0');
    const mm = String(minute).padStart(2, '0');
    return mode === 'weekly' ? `每周${REBOOT_WEEKDAYS[weekday] || '一'} ${hh}:${mm}` : `每天 ${hh}:${mm}`;
  }

  function formatRebootDelay(seconds) {
    const total = Math.max(0, Number(seconds) || 0);
    if (total >= 86400) return `${Math.floor(total / 86400)} 天 ${Math.floor((total % 86400) / 3600)} 小时`;
    if (total >= 3600) return `${Math.floor(total / 3600)} 小时 ${Math.floor((total % 3600) / 60)} 分钟`;
    return `${Math.max(1, Math.round(total / 60))} 分钟`;
  }

  function rebootFormValues() {
    const enabled = document.getElementById('reboot-enabled').checked;
    const mode = document.getElementById('reboot-mode').value === 'weekly' ? 'weekly' : 'daily';
    const weekday = Number(document.getElementById('reboot-weekday').value) || 0;
    const time = parseRebootTime(document.getElementById('reboot-time').value) || { hour: 3, minute: 0 };
    return { enabled, mode, weekday, hour: time.hour, minute: time.minute };
  }

  function renderRebootPanel() {
    const reboot = rebootStatus();
    const supported = state.systemApiAvailable;
    const connected = !!state.connected;
    const firmwareSupports = !!reboot;
    const busy = state.reboot.busy || state.authPending || state.disconnecting || state.wifiBusy ||
      !!thermal?.hasTemporaryControl();
    document.getElementById('reboot-state').textContent = !connected ? '未连接设备'
      : !firmwareSupports ? '固件不支持' : state.reboot.busy ? '正在重启…' : '已连接';
    const support = document.getElementById('reboot-support-note');
    const supportText = !supported ? '当前应用版本不支持设备重启，请先更新 App。'
      : !firmwareSupports ? '当前固件不支持设备重启，请先升级固件。' : '';
    support.textContent = supportText;
    support.hidden = !supportText;
    const nowButton = document.getElementById('reboot-now');
    nowButton.disabled = !supported || !firmwareSupports || !connected || busy;
    nowButton.textContent = state.reboot.busy ? '设备正在重启…' : '立即重启设备';
    const editable = supported && firmwareSupports && connected && !busy;
    for (const id of ['reboot-enabled', 'reboot-mode', 'reboot-weekday', 'reboot-time', 'reboot-save']) {
      document.getElementById(id).disabled = !editable;
    }
    document.getElementById('reboot-weekday-field').hidden = document.getElementById('reboot-mode').value !== 'weekly';
    // 用户正在编辑或刚保存后不回填，避免覆盖输入。
    const recentlySaved = Date.now() - state.reboot.savedAt < 5000;
    if (firmwareSupports && !state.reboot.dirty && !recentlySaved) {
      document.getElementById('reboot-enabled').checked = reboot.enabled === true;
      document.getElementById('reboot-mode').value = reboot.mode === 'weekly' ? 'weekly' : 'daily';
      document.getElementById('reboot-weekday').value = String(Math.min(6, Math.max(0, Number(reboot.weekday) || 0)));
      const hh = String(Math.min(23, Math.max(0, Number(reboot.hour) || 0))).padStart(2, '0');
      const mm = String(Math.min(59, Math.max(0, Number(reboot.minute) || 0))).padStart(2, '0');
      document.getElementById('reboot-time').value = `${hh}:${mm}`;
    }
    const next = document.getElementById('reboot-next');
    if (!firmwareSupports) next.textContent = '';
    else if (!reboot.enabled) next.textContent = '定时重启已关闭。';
    else {
      const desc = rebootTimeText(reboot.mode, Number(reboot.weekday) || 0,
        Number(reboot.hour) || 0, Number(reboot.minute) || 0);
      const remain = Number(reboot.nextInSeconds);
      next.textContent = Number.isFinite(remain)
        ? `已启用：${desc}；设备约 ${formatRebootDelay(remain)}后重启。` : `已启用：${desc}。`;
    }
    maybeResyncReboot();
  }

  // 设备断电/长时间离线后倒计时会偏移；每次页面会话按手机时间静默校准一次。
  function maybeResyncReboot() {
    const reboot = rebootStatus();
    if (!state.systemApiAvailable || !state.connected || !reboot?.enabled || state.reboot.syncDone) return;
    if (state.reboot.busy || state.reboot.dirty || Date.now() - state.reboot.savedAt < 5000) return;
    const mode = reboot.mode === 'weekly' ? 'weekly' : 'daily';
    const weekday = Math.min(6, Math.max(0, Number(reboot.weekday) || 0));
    const hour = Math.min(23, Math.max(0, Number(reboot.hour) || 0));
    const minute = Math.min(59, Math.max(0, Number(reboot.minute) || 0));
    const target = rebootDelaySeconds(mode, weekday, hour, minute);
    const current = Number(reboot.nextInSeconds);
    state.reboot.syncDone = true;
    if (Number.isFinite(current) && Math.abs(current - target) <= 300) return;
    nativeRequest('setRebootSchedule', {
      enabled: true, mode, weekday, hour, minute, delaySeconds: target
    }).catch(() => { /* 校准失败不打扰用户；保存时仍会重新下发。 */ });
  }

  async function saveRebootSchedule() {
    if (!state.systemApiAvailable || !state.connected || state.reboot.busy || thermal?.hasTemporaryControl()) return;
    clearError();
    const values = rebootFormValues();
    const delaySeconds = rebootDelaySeconds(values.mode, values.weekday, values.hour, values.minute);
    state.reboot.busy = true;
    renderRebootPanel();
    try {
      await nativeRequest('setRebootSchedule', { ...values, delaySeconds });
      state.reboot.dirty = false;
      state.reboot.savedAt = Date.now();
      state.reboot.syncDone = true;
      updateMessage('reboot-message', values.enabled
        ? `已保存：${rebootTimeText(values.mode, values.weekday, values.hour, values.minute)}。`
        : '已关闭定时重启。');
      showToast(values.enabled ? '定时重启已保存' : '定时重启已关闭');
    } catch (error) {
      updateMessage('reboot-message', `保存失败：${error.message}`);
    } finally {
      state.reboot.busy = false;
      updateNetworkAvailability();
      renderRebootPanel();
    }
  }

  function requestRebootNow() {
    if (!state.systemApiAvailable || !state.connected || state.reboot.busy || thermal?.hasTemporaryControl()) return;
    const now = Date.now();
    if (now >= state.reboot.confirmUntil) {
      // 两步确认，避免误触把温控中断数秒。
      state.reboot.confirmUntil = now + 5000;
      document.getElementById('reboot-now').textContent = '再次点击确认重启';
      updateMessage('reboot-message', '重启会中断温控约数秒；再次点击“确认重启”执行。');
      clearTimeout(state.reboot.confirmTimer);
      state.reboot.confirmTimer = setTimeout(() => {
        state.reboot.confirmUntil = 0;
        renderRebootPanel();
      }, 5000);
      return;
    }
    state.reboot.confirmUntil = 0;
    clearTimeout(state.reboot.confirmTimer);
    state.reboot.busy = true;
    renderRebootPanel();
    nativeRequest('rebootDevice').then(result => {
      updateMessage('reboot-message', result?.message || '设备正在重启，请稍后重新连接蓝牙。');
      renderRebootPanel();
    }).catch(error => {
      state.reboot.busy = false;
      updateMessage('reboot-message', `重启失败：${error.message}`);
      renderRebootPanel();
    });
  }

  function updateNetworkAvailability() {
    const wifi = hotspotState();
    const connected = !!state.connected;
    const hasCredentials = wifi?.enabled && wifi.apActive && !wifi.error &&
      typeof wifi.ssid === 'string' && !!wifi.ssid && typeof wifi.password === 'string' && /^\d{8}$/.test(wifi.password);
    const wifiSwitch = document.getElementById('wifi-toggle');
    // 开关回显 ESP 的设定；实际启停以 apActive 为准，不能用点击结果代替回读。
    wifiSwitch.checked = wifi?.enabled === true;
    // 旧 WebView 对 role=switch 的原生态映射不完整时，显式同步 aria-checked。
    wifiSwitch.setAttribute('aria-checked', String(wifiSwitch.checked));
    wifiSwitch.disabled = !wifi || state.wifiBusy || state.authPending || state.disconnecting ||
      !!thermal?.hasTemporaryControl();
    document.getElementById('wifi-hotspot').hidden = !hasCredentials;
    document.getElementById('wifi-ap-ssid').textContent = hasCredentials ? wifi.ssid : '—';
    document.getElementById('wifi-ap-password').textContent = hasCredentials ? wifi.password : '—';
    // 复制按钮：凭据未下发（或浏览器/旧壳不支持复制）时禁用；复制反馈进行中时保留"已复制"文案。
    for (const button of document.querySelectorAll('[data-copy-target]')) {
      const source = document.getElementById(button.dataset.copyTarget);
      const text = hasCredentials ? source?.textContent?.trim() || '' : '';
      const usable = copyAvailable() && !!text && text !== '—';
      button.disabled = !usable;
      if (!usable && state.copyTimers.has(button.id)) resetCopyFeedback(button);
    }
    document.getElementById('wifi-state').textContent = !connected ? '未连接设备'
      : state.wifiBusy ? '正在等待设备确认…' : !state.status ? '等待设备状态'
      : !wifi ? '当前固件不支持设备热点'
      : wifi.error ? hotspotError(wifi.enabled)
      : wifi.apActive ? (wifi.enabled ? '热点已开启' : '热点关闭中')
      : wifi.enabled ? '热点启动中' : '热点已关闭';
    // 热点已关闭（或凭据失效）时，自动连接状态也随之失效。
    if (!hasCredentials && state.hotspotWifi.connected) {
      state.hotspotWifi.connected = false;
      if (state.hotspotWifi.message.startsWith('已连接')) state.hotspotWifi.message = '';
    }
    renderHotspotWifi();
    // 引导文案随热点状态变化：自动连接优先，失败时仍可用下方名称/密码手动连接。
    document.getElementById('wifi-guide').textContent = !connected ? '请先在上方通过蓝牙连接设备。'
      : !wifi ? '当前固件不支持设备热点，升级固件后可用。'
      : wifi.error ? hotspotError(wifi.enabled)
      : hasCredentials ? (state.wifiApiAvailable
        ? (state.hotspotWifi.connected ? `已连接设备热点 ${wifi.ssid}。` : '点「连接热点」自动加入设备 Wi-Fi；连接后无需手动输入密码。')
        : `请在手机的 Wi-Fi 设置中连接 ${wifi.ssid}，并使用下方密码。`)
      : wifi.enabled ? '热点正在启动；启动后即可连接设备 Wi-Fi。'
      : '打开上方开关后热点才会开启，热点关闭不影响蓝牙连接。';

    const android = typeof window.AndroidBridge?.invoke === 'function';
    const ipv4 = wifiEndpoint();
    const ready = android && !!ipv4;
    document.getElementById('ota-button').disabled = !(connected && state.file && ready && !state.authPending &&
      !state.wifiBusy && !state.configBusy && !state.disconnecting && !thermal?.hasTemporaryControl());
    document.getElementById('ota-address').textContent = !android && state.bridgeAvailable ? '当前应用不支持升级'
      : ipv4 ? `设备热点 · ${ipv4}` : '热点地址 —';
    document.getElementById('ota-hint').textContent = !android && state.bridgeAvailable ? '当前 iOS 应用不支持固件升级，请使用 Android 或串口升级。'
      : !connected ? '请先在设置页连接设备蓝牙。'
      : ipv4 ? (state.hotspotWifi.connected
        ? `已连接设备热点${wifi?.ssid ? ` ${wifi.ssid}` : ''}，可以上传固件。`
        : state.wifiApiAvailable
          ? '请先在上方「设备热点」点「连接热点」，再上传固件。'
          : (hasCredentials ? `请先在手机系统设置连接热点 ${wifi.ssid}，并保持设备蓝牙连接。` : '请先在手机系统设置连接设备热点，并保持设备蓝牙连接。'))
      : '请在上方开启设备热点并连接设备 Wi-Fi。';
    document.getElementById('firmware-file').disabled = !android || state.authPending;
    document.getElementById('disconnect-button').disabled = !connected || state.authPending || state.disconnecting;
    updateOtaCancelAvailability();
    renderOnlineFirmware();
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
    if (name === 'updateProgress') {
      if (['apk', 'html', 'firmware'].includes(value?.kind)) renderUpdateProgress(value.kind, value);
    } else if (name === 'updateForeground') {
      if (state.updateApiAvailable && !state.updateBusy && state.updateOperations.size === 0) {
        void (async () => {
          try { await state.updateReadyPromise; await checkOnlineUpdates(); }
          catch (_) { /* 页面启动检查会显示错误，前台重复事件保持安静。 */ }
        })();
      }
      // 从后台回到前台仍未连接时再自动尝试一次；手动断开或手动扫描后本次会话不再打扰。
      autoConnectOnForeground();
    } else if (name === 'deviceFound' && value?.id) {
      state.devices.set(value.id, value);
      renderDevices();
      // 广播筛选已限定为温控器协议服务 UUID；自动连接先收集一小段时间再决定连哪台。
      if (state.autoConnect) scheduleAutoConnectSettle();
    } else if (name === 'scanState') {
      const pill = document.getElementById('connection-pill');
      if (value?.scanning && !state.connected) pill.classList.add('scanning');
      if (!value?.scanning) pill.classList.remove('scanning');
      // 自动连接期间保持“扫描设备”可点：用户随时可以接手手动扫描/连接。
      // 注意原生 startScan() 内部会先 stopScan() 发一次 scanning:false，不能据此判定扫描结束。
      document.getElementById('scan-button').disabled = !!value?.scanning && !state.autoConnect;
      if (value?.error) showError(value.error);
    } else if (name === 'connected') {
      finishAutoConnect();
      setAutoConnectStatus('');
      state.connected = value || {};
      thermal?.onConnectionChange();
      document.getElementById('connected-device').hidden = false;
      document.getElementById('connected-device-name').textContent = state.connected.name || '温控器';
      document.getElementById('device-list').hidden = true;
      setConnection(true, '蓝牙已连接');
      showToast('设备已安全连接');
      startStatusPolling();
      void readConfig(false);
    } else if (name === 'disconnected') {
      finishAutoConnect();
      clearInterval(state.statusPollTimer);
      state.statusPollTimer = null;
      state.statusRequestPending = false;
      state.connected = null;
      state.status = null;
      state.reboot.busy = false;
      state.reboot.syncDone = false;
      state.reboot.confirmUntil = 0;
      clearTimeout(state.reboot.confirmTimer);
      thermal?.onConnectionChange();
      state.lastFirmwareVersion = null;
      state.savedConfig = null;
      state.outputSetup = {};
      state.outputRpm = {};
      state.outputSpecial = {};
      state.detectMessage = '';
      void releaseHotspotWifi();
      applyDraft(defaultConfig());
      document.getElementById('connected-device').hidden = true;
      document.getElementById('device-list').hidden = false;
      setConnection(false, '未连接');
      renderStatus(null);
    } else if (name === 'hotspotWifi') {
      const connected = value?.state === 'connected';
      state.hotspotWifi.connected = connected;
      if (value?.state === 'lost' || value?.state === 'failed') {
        state.hotspotWifi.message = value?.message || '设备热点连接已断开，可在上方重新连接。';
      } else if (connected) {
        state.hotspotWifi.message = '';
      }
      updateNetworkAvailability();
    } else if (name === 'status') {
      applyStatus(value);
    } else if (name === 'otaProgress') {
      // 只有本机发起的上传才参与"可中止/不可中止"判定。
      if (state.authPending) setUploadPhase(uploadPhaseFor(value?.state, Number(value?.progressPercent) || 0));
      renderOtaProgress(value);
    } else if (name === 'error') {
      const message = value?.message ? describeDeviceError(value.message) : '设备通信出现问题，请重试。';
      // 自动连接刚起步就失败（例如权限被拒）时用面板内提示收尾，不弹红色横幅；连接阶段的失败交给下方回执。
      if (state.autoConnect && !state.connecting && !state.connected) {
        finishAutoConnect();
        nativeRequest('stopScan').catch(() => {});
        setAutoConnectStatus(`自动连接未开始：${message} 可点「扫描设备」手动重试。`);
        setConnection(false, '未连接');
      } else {
        showError(message);
      }
    }
    emit(name, value);
  }

  function startStatusPolling() {
    clearInterval(state.statusPollTimer);
    const poll = async () => {
      if (!state.connected || state.disconnecting || state.statusRequestPending || state.authPending || state.wifiBusy) return;
      const connection = state.connected;
      state.statusRequestPending = true;
      try { await nativeRequest('readStatus'); }
      catch (_) { /* 轮询失败不连续弹窗，后续周期会自动重试。 */ }
      finally { if (state.connected === connection) state.statusRequestPending = false; }
    };
    void poll();
    state.statusPollTimer = setInterval(poll, 1500);
  }

  function applyStatus(status) {
    if (!state.connected || !status || status.schemaVersion !== 1) return;
    const previousApActive = state.status?.wifi?.apActive === true;
    state.status = status;
    renderStatus(status);
    if (thermal) updateConfigAvailability();
    updateNetworkAvailability();
    renderRebootPanel();
    // 热点刚启动/关闭时补一次 Wi-Fi 连接状态；其余轮询由 refreshHotspotWifiState 自己节流。
    if (state.detail === 'ota' && state.wifiApiAvailable &&
        (previousApActive !== (status.wifi?.apActive === true))) {
      void refreshHotspotWifiState(true);
    }
    const firmwareVersion = currentFirmwareVersion();
    if (firmwareVersion && firmwareVersion !== state.lastFirmwareVersion) {
      state.lastFirmwareVersion = firmwareVersion;
      if (state.updateApiAvailable && firmwareVersion !== state.lastCheckedFirmwareVersion) {
        void (async () => {
          if (state.updateCheckPromise) await state.updateCheckPromise.catch(() => {});
          if (currentFirmwareVersion() !== state.lastCheckedFirmwareVersion) {
            try { await checkOnlineUpdates(); } catch (_) { /* 版本检查可由用户或前台事件重试。 */ }
          }
        })();
      }
    }
  }

  function renderLiveMetrics(status) {
    const temperature = status?.temperatureC;
    const reading = Number.isFinite(temperature) ? temperature.toFixed(1) : '—';
    document.getElementById('temperature-value').textContent = reading;
    document.getElementById('temperature-foot').textContent = status ? (temperature == null ? '温度不可用' : '设备本地实时采样') : '等待设备状态';
    for (const { id } of OUTPUTS) {
      const row = status?.outputs?.[id] || {};
      const port = id.replace('_', '-');
      const rpmNode = document.getElementById(`${port}-rpm`);
      const liveRpm = Number.isFinite(row.rpm) ? row.rpm : null;
      const duty = Number.isFinite(row.dutyPercent) ? row.dutyPercent : null;
      // 没有实测转速但记录了满速转速时，设备页显示按占空比换算的预计转速（带 ≈ 前缀）。
      const maxRpm = outputRecordRpm(id);
      const estimated = liveRpm === null && maxRpm && duty !== null ? Math.round(maxRpm * duty / 100) : null;
      rpmNode.textContent = liveRpm !== null ? String(liveRpm)
        : estimated !== null ? `≈${estimated}` : '—';
      document.getElementById(`${port}-duty`).textContent = duty === null ? '—'
        : estimated !== null ? `${duty}% · 占空比换算` : `${duty}%`;
    }
  }

  function renderStatus(status) {
    renderLiveMetrics(status);
    document.getElementById('firmware-label').textContent = `固件 ${status?.firmwareVersion || '—'}`;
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

  function setUploadPhase(phase) {
    if (state.uploadPhase === phase) return;
    state.uploadPhase = phase;
    updateOtaCancelAvailability();
  }

  // 进度 100% 或固件回报校验/切槽/重启，都说明字节已发完：只提示，不允许中止。
  function uploadPhaseFor(otaState, progressPercent) {
    if (progressPercent >= 100 || OTA_FLUSHING_STATES.includes(otaState)) return 'flushing';
    return otaState === 'failed' ? 'idle' : 'transfer';
  }

  // 停止传输按钮只在"正在发送字节"时出现；刷写阶段隐藏按钮并显示不可中断提示。
  function updateOtaCancelAvailability() {
    const button = document.getElementById('ota-cancel-button');
    const transferring = state.uploadPhase === 'transfer';
    document.getElementById('ota-cancel-actions').hidden = !transferring;
    button.disabled = !transferring || state.uploadCancelled;
    button.textContent = state.uploadCancelled ? '正在停止…' : '停止传输';
    document.getElementById('ota-cancel-note').hidden = state.uploadPhase !== 'flushing';
  }

  // 中止由原生执行：固件在传输期间接受中止，进入刷写（校验并切换启动分区）后一律拒绝。
  async function requestCancelUpload() {
    if (state.uploadPhase !== 'transfer' || state.uploadCancelled) return;
    state.uploadCancelled = true;
    updateOtaCancelAvailability();
    logOtaStage('已请求停止传输');
    try {
      const result = await nativeRequest('cancelUpload');
      document.getElementById('ota-progress-label').textContent = '已请求停止传输';
      showOtaResult(result?.message || '已请求停止传输，可重新选择固件再次升级。');
    } catch (error) {
      // 原生拒绝（例如已进入刷写阶段）时恢复按钮状态，并按原生提示解释原因。
      state.uploadCancelled = false;
      if (String(error.message).includes('刷写')) setUploadPhase('flushing');
      else updateOtaCancelAvailability();
      showOtaResult(error.message, true);
    }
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

  async function connectDevice(device, options = {}) {
    if (state.connecting || state.connected || state.disconnecting) return;
    state.connecting = true;
    clearError();
    setConnection(false, options.auto ? '正在自动连接…' : '连接中…');
    if (options.auto) document.getElementById('connection-pill').classList.add('scanning');
    try {
      await nativeRequest('connect', { id: device.id });
      if (options.auto) finishAutoConnect();
    } catch (error) {
      if (!state.connected) setConnection(false, '未连接');
      if (options.auto) {
        finishAutoConnect();
        setAutoConnectStatus(`自动连接未成功：${error.message} 可点「扫描设备」手动连接。`);
      } else {
        showError(error.message);
      }
    } finally { state.connecting = false; }
  }

  // ———— 自动连接：页面首帧后扫描一次并连接；用户手动断开/手动扫描后本次页面会话不再自动尝试 ————
  const AUTO_CONNECT_TIMEOUT_MS = 15000;
  // 收到第一台设备后再等一小段，避免“先广播哪台就连哪台”；只发现一台才自动连接。
  const AUTO_CONNECT_SETTLE_MS = 1200;

  function setAutoConnectStatus(text) {
    const node = document.getElementById('auto-connect-status');
    if (!node) return;
    node.textContent = text || '';
    node.hidden = !text;
  }

  function finishAutoConnect() {
    if (state.autoConnectTimer) {
      clearTimeout(state.autoConnectTimer);
      state.autoConnectTimer = null;
    }
    if (state.autoConnectSettleTimer) {
      clearTimeout(state.autoConnectSettleTimer);
      state.autoConnectSettleTimer = null;
    }
    state.autoConnect = false;
    state.autoConnectTarget = null;
  }

  function startAutoConnect() {
    if (!state.autoConnectEnabled || !state.bridgeAvailable || state.autoConnect || state.autoConnectSuppressed) return;
    if (state.connected || state.connecting || state.disconnecting) return;
    state.autoConnect = true;
    state.autoConnectTarget = null;
    state.scanStarted = true;
    setAutoConnectStatus('正在自动连接温控器…');
    setConnection(false, '正在自动连接…');
    document.getElementById('connection-pill').classList.add('scanning');
    clearTimeout(state.autoConnectTimer);
    state.autoConnectTimer = setTimeout(() => {
      if (!state.autoConnect) return;
      finishAutoConnect();
      nativeRequest('stopScan').catch(() => {});
      setAutoConnectStatus(state.devices.size
        ? '自动连接超时，请点「扫描设备」手动重试。'
        : '自动连接未发现温控器。请确认设备已通电并在蓝牙范围内，再点「扫描设备」重试。');
      if (!state.connected) setConnection(false, '未连接');
    }, AUTO_CONNECT_TIMEOUT_MS);
    nativeRequest('scan').catch(error => {
      if (!state.autoConnect) return;
      finishAutoConnect();
      setAutoConnectStatus(`自动连接未开始：${error.message} 可点「扫描设备」手动重试。`);
      if (!state.connected) setConnection(false, '未连接');
    });
  }

  // 扫描到设备后延迟决定：只发现一台才连；多台交给用户在列表里选，避免连错或触发陌生设备配对。
  function scheduleAutoConnectSettle() {
    if (!state.autoConnect || state.autoConnectTarget || state.autoConnectSettleTimer) return;
    state.autoConnectSettleTimer = setTimeout(() => {
      state.autoConnectSettleTimer = null;
      if (!state.autoConnect || state.connected || state.connecting || state.autoConnectTarget) return;
      if (state.devices.size === 1) {
        autoConnectTo(state.devices.values().next().value);
        return;
      }
      finishAutoConnect();
      nativeRequest('stopScan').catch(() => {});
      setAutoConnectStatus(`发现 ${state.devices.size} 台温控器，请在下方列表点「配对并连接」选择。`);
      if (!state.connected && !state.connecting) setConnection(false, '未连接');
    }, AUTO_CONNECT_SETTLE_MS);
  }

  // 用户主动操作（点扫描、点断开）后取消自动连接，避免刚断开会话又被自动连上。
  function cancelAutoConnect() {
    if (!state.autoConnect) return;
    finishAutoConnect();
    setAutoConnectStatus('');
    nativeRequest('stopScan').catch(() => {});
    if (!state.connected && !state.connecting) setConnection(false, '未连接');
  }

  function autoConnectTo(device) {
    if (!state.autoConnect || state.connected || state.connecting || state.autoConnectTarget) return;
    // 已找到唯一设备：取消“未发现设备”超时，连接阶段交给原生配对/GATT 超时和事件收尾。
    if (state.autoConnectTimer) {
      clearTimeout(state.autoConnectTimer);
      state.autoConnectTimer = null;
    }
    state.autoConnectTarget = device.id;
    void connectDevice(device, { auto: true });
  }

  function autoConnectOnForeground() {
    if (!state.autoConnectEnabled || !state.bridgeAvailable || state.autoConnectSuppressed || state.connected ||
        state.connecting || state.disconnecting || state.autoConnect) return;
    startAutoConnect();
  }

  function outputSignature(output) {
    return JSON.stringify([output.mode, output.frequencyHz, Math.fround(output.minStartPercent), output.ppr]);
  }

  // 手机本机接口记录 = 基础接线指纹 + 满速转速 + 特殊接线标记；不写入设备配置。
  // 前 4 项仍是基础指纹，旧版本只写 4 项也兼容。
  function setupFingerprint(output, rpm = null, special = null) {
    const base = [output.mode, output.frequencyHz, Math.fround(output.minStartPercent), output.ppr];
    const hasRpm = Number.isFinite(rpm) && rpm > 0;
    // 没有额外记录时仍写旧的 4 项指纹，兼容旧页面/旧记录。
    if (!hasRpm && !special) return JSON.stringify(base);
    return JSON.stringify([...base, hasRpm ? rpm : null, special || null]);
  }

  function parseSetupRecord(value) {
    if (typeof value !== 'string' || !value) return null;
    try {
      const array = JSON.parse(value);
      if (!Array.isArray(array) || array.length < 4) return null;
      return {
        signature: JSON.stringify(array.slice(0, 4)),
        rpm: Number.isFinite(array[4]) && array[4] > 0 ? array[4] : null,
        special: array[5] && typeof array[5] === 'object' ? array[5] : null
      };
    } catch (_) { return null; }
  }

  function setupMatches(value, output) {
    const record = parseSetupRecord(value);
    return record ? record.signature === outputSignature(output) : value === outputSignature(output);
  }

  // 从手机本机记录恢复满速转速与特殊接线标记；只有指纹仍与设备当前配置一致才采用，避免显示过期记录。
  function restoreOutputSetupRecords(outputs = state.savedConfig?.outputs || []) {
    state.outputRpm = {};
    state.outputSpecial = {};
    for (const output of outputs) {
      const record = parseSetupRecord(state.outputSetup[output.id]);
      if (!record || record.signature !== outputSignature(output)) continue;
      if (record.rpm !== null) state.outputRpm[output.id] = record.rpm;
      if (record.special) state.outputSpecial[output.id] = record.special;
    }
  }

  function outputRecordRpm(id) {
    return Number.isFinite(state.outputRpm[id]) ? state.outputRpm[id] : null;
  }

  function outputRecordSpecial(id) {
    return state.outputSpecial[id] || null;
  }

  // 组内用于占空比↔转速换算的满速值：优先测速输入口，其次组内任一已记录接口。
  function groupMaxRpm(group) {
    if (!group) return null;
    const preferred = group.tachOutput ? outputRecordRpm(group.tachOutput) : null;
    if (preferred) return preferred;
    for (const id of group.outputs || []) {
      const rpm = outputRecordRpm(id);
      if (rpm) return rpm;
    }
    return null;
  }

  function configuredOutputs() {
    if (!state.savedConfig) return [];
    return OUTPUTS.filter(defaultOutput => {
      const output = state.savedConfig.outputs.find(item => item.id === defaultOutput.id);
      if (!output) return false;
      // 旧版本没有确认标记，保留已经改动过的接线参数。
      return setupMatches(state.outputSetup[output.id], output) || outputSignature(output) !== outputSignature(defaultOutput);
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

  function savedVisibleGroups() {
    const visible = new Set(configuredOutputs().map(output => output.id));
    return (state.savedConfig?.groups || []).map(group => ({
      ...groupWithOutputs(group, group.outputs.filter(id => visible.has(id))),
      curve: group.curve.map(point => [...point])
    })).filter(group => group.outputs.length);
  }

  function resetCurveEditor() {
    state.curveGroups = savedVisibleGroups();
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
    document.getElementById('over-temp').value = state.config.overTempC;
    document.getElementById('ntc-supply').value = state.config.ntcSupplyMv;
    renderOutputs();
    resetCurveEditor();
  }

  // 第 4 脚控制（四线/独立 PWM）与 EN 斩波（两线/三线）互相切换时的频率联动；
  // 三线内部“测速 ↔ PWM”也走同一套默认值，其它切换不动用户输入。
  function applyModeFrequencyDefault(output, previousMode, nextMode, frequencyField) {
    if (nextMode === previousMode) return null;
    const toChopping = EN_CHOPPING_MODES.includes(nextMode) && CONTROL_PIN_MODES.includes(previousMode);
    const toControlPin = CONTROL_PIN_MODES.includes(nextMode) && EN_CHOPPING_MODES.includes(previousMode);
    let adjusted = null;
    if (toChopping && Number(output.frequencyHz) === FOUR_WIRE_DEFAULT_HZ) adjusted = CHOPPING_DEFAULT_HZ;
    else if (toControlPin && Number(output.frequencyHz) <= 1000) adjusted = FOUR_WIRE_DEFAULT_HZ;
    if (adjusted === null) return null;
    output.frequencyHz = adjusted;
    const input = frequencyField?.children?.[0];
    if (input) input.value = adjusted;
    return adjusted;
  }

  // 负载接线下拉的三个“线数”值 ↔ 固件 mode。三线还要看第三根线是测速还是 PWM：
  // 测速 → three_wire（EN 斩波 + FG），PWM → independent_pwm（第 4 脚 PWM，无 FG）。
  function wiringLineChoice(mode) {
    return mode === 'two_wire' ? 'two' : mode === 'four_wire' ? 'four' : 'three';
  }

  function thirdWireChoice(mode) {
    return mode === 'independent_pwm' ? 'pwm' : 'tach';
  }

  function modeForWiring(line, third, outputId) {
    if (line === 'two') return 'two_wire';
    if (line === 'four') return 'four_wire';
    // 水泵没有 FG 测速通道，固件也不接受 pump 的 three_wire；三线只能是 PWM 控制线。
    if (outputId === 'pump' || third === 'pwm') return 'independent_pwm';
    return 'three_wire';
  }

  // ———— 特殊接线（只接 PWM / PWM+测速 / 两口并用）与满速转速记录 ————
  function outputLabel(id) {
    return OUTPUTS.find(item => item.id === id)?.label || id;
  }

  function cloneSpecial(special) {
    if (!special || typeof special !== 'object') return null;
    return { ...special, pair: Array.isArray(special.pair) ? [...special.pair] : special.pair };
  }

  function isSpecialSetup(special) {
    return !!special && ['pwm', 'pwm_tach', 'parallel'].includes(special.kind);
  }

  // 特殊接线 → 固件 mode：只接PWM = 独立PWM；PWM+测速 = 四线；两口并用按负载控制方式。
  function modeForSpecial(special) {
    if (!isSpecialSetup(special)) return null;
    if (special.kind === 'pwm') return 'independent_pwm';
    if (special.kind === 'pwm_tach') return 'four_wire';
    if (special.control === 'none_pwm') return 'two_wire';
    if (special.control === 'pwm_tach') return 'four_wire';
    return 'independent_pwm';
  }

  // 两口并用时只有“控制/测速口”是信号口；供电口固定独立 PWM（EN 常通、第 4 脚空闲）。
  function modeForSpecialPort(special, outputId) {
    if (!isSpecialSetup(special)) return null;
    if (special.kind !== 'parallel') return modeForSpecial(special);
    if (special.control === 'none_pwm') return 'two_wire';
    return special.signal === outputId ? modeForSpecial(special) : 'independent_pwm';
  }

  function specialNoteText(special) {
    if (!isSpecialSetup(special)) return '';
    if (special.kind !== 'parallel') return SPECIAL_MODE_NOTES[special.kind] || '';
    return SPECIAL_MODE_NOTES[`parallel_${special.control}`] || '';
  }

  function specialTachCapable(special, mode) {
    if (isSpecialSetup(special)) {
      if (special.kind === 'pwm_tach') return true;
      if (special.kind === 'parallel') return special.control === 'pwm_tach';
      return false;
    }
    return mode === 'three_wire' || mode === 'four_wire';
  }

  function pairOther(pair, outputId) {
    if (!Array.isArray(pair)) return null;
    return pair.find(id => id !== outputId) || null;
  }

  function parallelPartnerChoices(outputId, control) {
    // 无 PWM 的负载只有风扇 A + 风扇 B 可以并联；有 PWM 的负载可与水泵并联。
    if (control === 'none_pwm') {
      if (!['fan_a', 'fan_b'].includes(outputId)) return [];
      return OUTPUTS.filter(item => item.id !== outputId && ['fan_a', 'fan_b'].includes(item.id));
    }
    return OUTPUTS.filter(item => item.id !== outputId);
  }

  function makeSpecialDraft(outputId, kind, previous = null) {
    if (kind !== 'parallel') return { kind };
    const control = previous?.kind === 'parallel' && previous.control ? previous.control : 'pwm';
    const partner = parallelPartnerChoices(outputId, control)[0]?.id || null;
    return {
      kind: 'parallel',
      control,
      pair: partner ? [outputId, partner] : [outputId],
      signal: control === 'none_pwm' ? null : outputId
    };
  }

  let syncDetectControls = null;

  // 共用 FAN_EN：任一风扇为两线/三线时，风扇 A/B 必须同组，否则设备按 fan_en_group 拒绝配置。
  function fanEnGroupStatus() {
    const shared = (state.config?.outputs || []).filter(output =>
      ['fan_a', 'fan_b'].includes(output.id) && EN_CHOPPING_MODES.includes(output.mode));
    if (shared.length === 0) return 'none';
    const groups = state.curveGroups?.length ? state.curveGroups : (state.savedConfig?.groups || []);
    const owners = shared.map(output => groups.find(group => group.outputs.includes(output.id))?.id || null);
    if (owners.some(owner => owner === null)) return 'none';
    return new Set(owners).size > 1 ? 'split' : 'shared';
  }

  // 共用 FAN_EN 的原理性说明收进标题旁的「?」气泡；只有“未同组”错误内联醒目显示。
  function fanEnHintText() {
    const status = fanEnGroupStatus();
    return status === 'shared' ? FAN_EN_HINT_SHARED : status === 'split' ? FAN_EN_GROUP_HINT : FAN_EN_HINT_IDLE;
  }

  function updateFanEnHint() {
    const node = document.getElementById('fan-en-hint');
    const status = fanEnGroupStatus();
    const inline = status === 'split' ? FAN_EN_GROUP_ERROR : '';
    node.textContent = inline;
    node.hidden = !inline;
    node.classList.toggle('fan-en-warn', status === 'split');
  }

  // 固件错误码（如 fan_en_group）统一翻译成可读文案，本地校验抛出的中文原样透传。
  function describeDeviceError(message) {
    const text = String(message ?? '');
    for (const [code, readable] of Object.entries(DEVICE_ERROR_MESSAGES)) {
      if (text === code || text.includes(code)) return readable;
    }
    return text || '操作失败，请重试。';
  }

  function renderOutputs() {
    const root = document.getElementById('outputs-editor');
    const port = OUTPUTS.find(item => item.id === state.outputId);
    const output = state.config.outputs.find(item => item.id === state.outputId);
    document.getElementById('outputs-title').textContent = port ? `${port.label} 设置` : '输出设置';
    if (!port || !output) { root.replaceChildren(); syncDetectControls = null; return; }
    const card = document.createElement('article'); card.className = 'output-card';
    card.setAttribute('aria-labelledby', 'outputs-title');
    const grid = document.createElement('div'); grid.className = 'form-grid';
    const note = document.createElement('p');
    note.className = 'panel-copy thermal-mode-note';
    const conversion = document.createElement('p');
    conversion.className = 'panel-copy rpm-conversion';

    // 特殊接线草稿来自手机本机记录；改动先落内存，点“保存输出设置”时才写设备与本机记录。
    let special = isSpecialSetup(outputRecordSpecial(port.id)) ? cloneSpecial(outputRecordSpecial(port.id)) : null;
    if (special?.kind === 'parallel') {
      if (!Array.isArray(special.pair)) special.pair = [port.id];
      if (!special.signal && special.control !== 'none_pwm') special.signal = port.id;
    }

    const frequency = numberField('PWM 频率', output.frequencyHz, 1, 40000, value => { output.frequencyHz = value; }, PWM_FREQUENCY_HINT);
    const start = numberField('最小启动占空比（%）', output.minStartPercent, 0, 100, value => { output.minStartPercent = value; }, MIN_START_HINT);
    const ppr = numberField('测速 PPR（每转脉冲数）', output.ppr, 1, 16, value => { output.ppr = value; }, PPR_HINT);

    // 满速转速 + 检测按钮：所有接线都可手填；只有带测速的接线能自动检测。
    const rpmWrapper = document.createElement('div');
    rpmWrapper.className = 'form-field number-field rpm-field';
    const rpmInput = document.createElement('input');
    rpmInput.type = 'number'; rpmInput.min = 0; rpmInput.max = MAX_RPM; rpmInput.step = 1;
    rpmInput.inputMode = 'numeric'; rpmInput.placeholder = '例如 1500';
    rpmInput.value = outputRecordRpm(port.id) ?? '';
    rpmInput.setAttribute('aria-label', '满速转速（RPM）');
    const rpmHead = document.createElement('span');
    rpmHead.className = 'field-head rpm-head';
    const rpmLabel = document.createElement('span');
    rpmLabel.className = 'field-label';
    rpmLabel.textContent = '满速转速（RPM）';
    const detectButton = document.createElement('button');
    detectButton.type = 'button';
    detectButton.className = 'button button-secondary button-small detect-rpm';
    detectButton.textContent = '检测转速';
    const rpmHintButton = document.createElement('button');
    rpmHintButton.type = 'button';
    rpmHintButton.className = 'hint-button';
    rpmHintButton.textContent = '?';
    rpmHintButton.setAttribute('aria-label', '满速转速说明');
    rpmHead.append(rpmLabel, detectButton, rpmHintButton);
    rpmWrapper.append(rpmInput, rpmHead);
    enhanceInfoButton(rpmHintButton, rpmWrapper, () => RPM_HINT);
    const detectHint = document.createElement('p');
    detectHint.className = 'muted detect-status';
    detectHint.hidden = true;
    rpmWrapper.append(detectHint);
    rpmInput.addEventListener('input', () => {
      const value = rpmInput.valueAsNumber;
      state.outputRpm[port.id] = Number.isFinite(value) && value > 0 ? Math.min(MAX_RPM, Math.round(value)) : null;
      syncConversion();
    });

    let thirdChoice = thirdWireChoice(output.mode);
    let thirdSelect = null;
    const third = selectField('第三条线功能', thirdChoice, port.id === 'pump' ? THIRD_WIRE_OPTIONS.pump : THIRD_WIRE_OPTIONS.fan,
      value => {
        thirdChoice = value;
        if (lineValue() !== 'three') return;
        const previous = output.mode;
        const nextMode = modeForWiring('three', value, port.id);
        const adjusted = applyModeFrequencyDefault(output, previous, nextMode, frequency);
        output.mode = nextMode;
        syncWiringFields();
        updateFanEnHint();
        if (adjusted) showToast(`已按接线模式把 PWM 频率调整为 ${adjusted} Hz。`);
      }, THIRD_WIRE_HINT);
    thirdSelect = third.children[0];

    // “负载接线”的当前值：特殊接线草稿存在时显示“特殊接线”。
    const lineValue = () => (special ? 'special' : wiringLineChoice(output.mode));
    const specialField = selectField('特殊接线方式', special?.kind || 'pwm', SPECIAL_WIRING_OPTIONS, value => {
      const previous = output.mode;
      special = makeSpecialDraft(port.id, value, special);
      state.outputSpecial[port.id] = cloneSpecial(special);
      const adjusted = applyModeFrequencyDefault(output, previous, modeForSpecialPort(special, port.id), frequency);
      output.mode = modeForSpecialPort(special, port.id);
      syncWiringFields();
      updateFanEnHint();
      if (adjusted) showToast(`已按接线模式把 PWM 频率调整为 ${adjusted} Hz。`);
    }, SPECIAL_WIRING_HINT);
    const specialSelect = specialField.children[0];

    const controlOptions = port.id === 'pump'
      ? PARALLEL_CONTROL_OPTIONS.filter(([key]) => key !== 'none_pwm')
      : PARALLEL_CONTROL_OPTIONS;
    const controlField = selectField('负载控制方式', special?.control || 'pwm', controlOptions, value => {
      if (special?.kind !== 'parallel') return;
      const previous = output.mode;
      special.control = value;
      special.signal = value === 'none_pwm' ? null : port.id;
      const partners = parallelPartnerChoices(port.id, value);
      if (!partners.some(item => item.id === pairOther(special.pair, port.id)) && partners[0]) {
        special.pair = [port.id, partners[0].id];
      }
      const adjusted = applyModeFrequencyDefault(output, previous, modeForSpecialPort(special, port.id), frequency);
      output.mode = modeForSpecialPort(special, port.id);
      state.outputSpecial[port.id] = cloneSpecial(special);
      syncWiringFields();
      updateFanEnHint();
      if (adjusted) showToast(`已按接线模式把 PWM 频率调整为 ${adjusted} Hz。`);
    }, PARALLEL_CONTROL_HINT);
    const controlSelect = controlField.children[0];

    const partnerField = selectField('并联接口', '', [['', '请选择']], value => {
      if (special?.kind !== 'parallel' || !value) return;
      special.pair = [port.id, value];
      state.outputSpecial[port.id] = cloneSpecial(special);
      syncWiringFields();
      updateFanEnHint();
    }, PARALLEL_PARTNER_HINT);
    const partnerSelect = partnerField.children[0];

    const line = selectField('负载接线', lineValue(), WIRING_LINE_OPTIONS, value => {
      const previous = output.mode;
      if (value === 'special') {
        special = makeSpecialDraft(port.id, 'pwm');
        state.outputSpecial[port.id] = cloneSpecial(special);
        const adjusted = applyModeFrequencyDefault(output, previous, modeForSpecialPort(special, port.id), frequency);
        output.mode = modeForSpecialPort(special, port.id);
        if (adjusted) showToast(`已按接线模式把 PWM 频率调整为 ${adjusted} Hz。`);
      } else {
        special = null;
        state.outputSpecial[port.id] = null;
        const nextMode = modeForWiring(value, thirdChoice, port.id);
        const adjusted = applyModeFrequencyDefault(output, previous, nextMode, frequency);
        output.mode = nextMode;
        if (adjusted) showToast(`已按接线模式把 PWM 频率调整为 ${adjusted} Hz。`);
      }
      syncWiringFields();
      updateFanEnHint();
    }, WIRING_HINT);
    const lineSelect = line.children[0];

    const isSupplyPort = () => special?.kind === 'parallel' && !!special.signal && special.signal !== port.id;
    const fieldControl = field => field?.children?.[0] || null;
    const setFieldDisabled = (field, disabled) => {
      const control = fieldControl(field);
      if (control) control.disabled = disabled;
    };

    function rebuildPartnerOptions() {
      const partners = parallelPartnerChoices(port.id, special.control);
      const current = pairOther(special.pair, port.id);
      if (!partners.some(item => item.id === current) && partners[0]) special.pair = [port.id, partners[0].id];
      partnerSelect.replaceChildren(...partners.map(item => {
        const option = document.createElement('option');
        option.value = item.id;
        option.textContent = `${outputLabel(port.id)} + ${item.label}`;
        return option;
      }));
      const selected = pairOther(special.pair, port.id);
      if (partners.some(item => item.id === selected)) partnerSelect.value = selected;
      partnerField.hidden = partners.length === 0;
    }

    function syncConversion() {
      const maxRpm = outputRecordRpm(port.id);
      conversion.textContent = maxRpm
        ? `占空比换算：满速 ${maxRpm} RPM · 25% ≈ ${Math.round(maxRpm * 0.25)} RPM · 50% ≈ ${Math.round(maxRpm * 0.5)} RPM · 100% = ${maxRpm} RPM。`
        : '满速转速未记录：带测速的接线可点「检测转速」自动读取，也可手填铭牌满速，之后按占空比换算显示。';
      conversion.hidden = false;
    }

    function detectAllowed() {
      if (!state.connected || !state.savedConfig) return false;
      if (state.configBusy || state.authPending || state.wifiBusy || state.disconnecting || state.detectingOutput) return false;
      if (thermal?.hasTemporaryControl()) return false;
      if (isSupplyPort()) return false;
      return specialTachCapable(special, output.mode);
    }

    function syncDetect() {
      const allowed = detectAllowed();
      detectButton.disabled = !allowed;
      const status = state.detectMessage;
      const reason = !state.connected ? '连接设备后可检测转速。'
        : !state.savedConfig ? '读取设备配置后可检测转速。'
          : state.detectingOutput ? '正在检测转速，请保持连接…'
            : isSupplyPort() ? '这是两口并用的供电口，没有测速信号；控制/测速口是 ' + outputLabel(special.signal) + '。'
              : !specialTachCapable(special, output.mode)
                ? '当前接线没有测速信号，无法自动检测；可手填铭牌满速。' : '';
      const text = state.detectingOutput && status ? status : reason;
      detectHint.textContent = text;
      detectHint.hidden = !text;
    }

    function syncWiringFields() {
      const supplyPort = isSupplyPort();
      const currentLine = lineValue();
      lineSelect.value = currentLine;
      setFieldDisabled(line, supplyPort);
      third.hidden = currentLine !== 'three';
      thirdChoice = thirdWireChoice(output.mode);
      thirdSelect.value = thirdChoice;
      setFieldDisabled(third, supplyPort);
      specialField.hidden = currentLine !== 'special';
      specialSelect.value = special?.kind || 'pwm';
      setFieldDisabled(specialField, supplyPort);
      const parallel = currentLine === 'special' && special?.kind === 'parallel';
      controlField.hidden = !parallel;
      partnerField.hidden = !parallel;
      if (parallel) {
        controlSelect.value = special.control;
        setFieldDisabled(controlField, supplyPort);
        rebuildPartnerOptions();
        setFieldDisabled(partnerField, supplyPort);
      }
      // 两口并用的频率必须两个口一致：保存时会把另一个口同步为这里的值。
      setFieldDisabled(frequency, supplyPort);
      const noteText = special ? specialNoteText(special) : (MODE_NOTES[output.mode] || '');
      const supplyText = supplyPort
        ? ` 供电并联口由 ${outputLabel(special.signal)} 的设置控制，请到该接口修改两口并用配置。` : '';
      note.textContent = `${noteText}${supplyText}`;
      note.hidden = !note.textContent;
      syncConversion();
      syncDetect();
      window.thermoSelects?.sync?.();
    }

    detectButton.addEventListener('click', () => {
      void detectOutputRpm(port.id, {
        tachCapable: () => specialTachCapable(special, output.mode),
        onFilled: value => {
          rpmInput.value = String(value);
          state.outputRpm[port.id] = value;
          syncConversion();
        }
      });
    });

    grid.append(line, third, specialField, controlField, partnerField, frequency, start, ppr, rpmWrapper);
    card.append(grid, note, conversion);
    root.replaceChildren(card);
    syncWiringFields();
    updateFanEnHint();
    syncDetectControls = () => { if (root.children.length) syncDetect(); };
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
      card.append(window.thermoCurveEditor.create(group, { ...NTC, maxPoints: MAX_CURVE_POINTS, rpmMax: groupMaxRpm(group) }));
      return card;
    }));
    updateConfigAvailability();
  }

  function textField(labelText, value, className, onChange) {
    const label = document.createElement('label'); label.textContent = labelText;
    const input = document.createElement('input'); input.type = 'text'; input.value = value || ''; input.maxLength = 32; input.autocomplete = 'off'; input.className = className;
    input.addEventListener('input', () => onChange(input.value)); label.append(input); return label;
  }

  // 帮助文本统一由 numberField 的可选 hint 参数承载；hint 不再内联，而是字段标题右侧的「?」气泡。
  let infoSeq = 0;
  const infoBubbles = new Set();
  let infoDismissersReady = false;

  function closeInfoBubble(entry) {
    if (!entry.open) return;
    entry.open = false;
    entry.bubble.hidden = true;
    entry.button.setAttribute('aria-expanded', 'false');
  }

  // 气泡宽度可能比左列字段到屏幕左边的空间更大；按按钮位置与视口夹取 left，
  // 下方放不下时翻到按钮上方，保证任何一列的「?」气泡都能完整显示。
  function positionInfoBubble(entry) {
    const { bubble, button, host } = entry;
    if (typeof bubble?.getBoundingClientRect !== 'function' || typeof button?.getBoundingClientRect !== 'function' ||
        typeof host?.getBoundingClientRect !== 'function') return;
    const viewportWidth = Number(window.innerWidth) || 360;
    const viewportHeight = Number(window.innerHeight) || 640;
    const margin = 8;
    const bubbleRect = bubble.getBoundingClientRect();
    const buttonRect = button.getBoundingClientRect();
    const hostRect = host.getBoundingClientRect();
    const width = bubbleRect.width || bubble.offsetWidth || Math.min(300, viewportWidth - 40);
    const height = bubbleRect.height || bubble.offsetHeight || 0;
    const buttonRight = Number.isFinite(buttonRect.right) ? buttonRect.right : buttonRect.left + bubbleRectWidth(buttonRect);
    const buttonBottom = Number.isFinite(buttonRect.bottom) ? buttonRect.bottom : buttonRect.top + bubbleRectHeight(buttonRect);
    const left = Math.min(Math.max(buttonRight - width, margin), Math.max(margin, viewportWidth - width - margin));
    const below = buttonBottom + 6;
    const above = buttonRect.top - height - 6;
    const preferredTop = below + height > viewportHeight - margin && above > margin ? above : below;
    // 上下都放不下（长说明 + 小视口）时再夹一次，配合 CSS max-height/overflow 保证气泡不越出视口。
    const top = Math.max(margin, Math.min(preferredTop, Math.max(margin, viewportHeight - height - margin)));
    bubble.style.left = `${Math.round(left - hostRect.left)}px`;
    bubble.style.top = `${Math.round(top - hostRect.top)}px`;
    bubble.style.right = 'auto';
  }

  function bubbleRectWidth(rect) {
    return Number.isFinite(rect.width) ? rect.width : 0;
  }

  function bubbleRectHeight(rect) {
    return Number.isFinite(rect.height) ? rect.height : 0;
  }

  function ensureInfoDismissers() {
    if (infoDismissersReady || typeof document.addEventListener !== 'function') return;
    infoDismissersReady = true;
    document.addEventListener('pointerdown', event => {
      for (const entry of infoBubbles) {
        if (entry.open && !entry.host.contains?.(event.target)) closeInfoBubble(entry);
      }
    }, true);
    document.addEventListener('keydown', event => {
      if (event.key !== 'Escape' && event.key !== 'Esc') return;
      for (const entry of infoBubbles) {
        if (!entry.open) continue;
        closeInfoBubble(entry);
        entry.button.focus?.({ preventScroll: true });
      }
    }, true);
    // 视口宽度变化时重新夹取位置；气泡绝对定位在宿主内，滚动时无需重算。
    if (typeof window.addEventListener === 'function') {
      window.addEventListener('resize', () => {
        for (const entry of infoBubbles) if (entry.open) positionInfoBubble(entry);
      }, { passive: true });
    }
  }

  // 说明文本可以是单段字符串，也可以是逐行数组；数组每项渲染成一行（• 开头），长说明不再挤成一段。
  function infoHintLines(text) {
    const source = Array.isArray(text) ? text : String(text ?? '').split('\n');
    return source.map(line => String(line ?? '').trim()).filter(line => line.length > 0);
  }

  function renderInfoBubbleLines(bubble, lines) {
    const joined = lines.join('\n');
    bubble.textContent = joined;
    if (typeof bubble.replaceChildren !== 'function' || typeof document.createElement !== 'function') return;
    try {
      bubble.replaceChildren(...lines.map(line => {
        const node = document.createElement('span');
        node.className = 'hint-line';
        node.textContent = line;
        return node;
      }));
    } catch (_) { /* 不支持子节点时保持纯文本。 */ }
  }

  function openInfoBubble(entry) {
    for (const other of infoBubbles) {
      if (other === entry) continue;
      closeInfoBubble(other);
      // 字段重绘后旧气泡的宿主已离开文档，顺手清掉，避免集合无限增长。
      if (other.host?.isConnected === false) infoBubbles.delete(other);
    }
    entry.open = true;
    renderInfoBubbleLines(entry.bubble, infoHintLines(entry.text()));
    entry.bubble.hidden = false;
    entry.button.setAttribute('aria-expanded', 'true');
    ensureInfoDismissers();
    positionInfoBubble(entry);
    entry.bubble.focus?.({ preventScroll: true });
  }

  // 圆形「?」按钮：点击开合气泡；外部点击 / Esc 关闭，aria-expanded 与 aria-controls 都补齐。
  function enhanceInfoButton(button, host, text) {
    if (!button || !host) return null;
    const bubble = document.createElement('div');
    bubble.className = 'hint-bubble';
    bubble.id = `hint-bubble-${++infoSeq}`;
    bubble.setAttribute('role', 'note');
    bubble.tabIndex = -1;
    bubble.hidden = true;
    host.append(bubble);
    button.setAttribute('aria-controls', bubble.id);
    button.setAttribute('aria-expanded', 'false');
    const entry = { button, host, bubble, open: false, text };
    button.addEventListener('click', event => {
      event?.stopPropagation?.();
      if (entry.open) closeInfoBubble(entry);
      else openInfoBubble(entry);
    });
    infoBubbles.add(entry);
    return entry;
  }

  function numberField(labelText, value, min, max, onChange, hint) {
    // 输入框仍是第一个子节点（既有模拟测试依赖 children[0]）；字段标题行用 order 排到上方。
    const wrapper = document.createElement('div');
    wrapper.className = 'form-field number-field';
    const input = document.createElement('input');
    input.type = 'number'; input.value = value; input.min = min; input.max = max; input.step = 'any';
    const head = document.createElement('span');
    head.className = 'field-head';
    const label = document.createElement('span');
    label.className = 'field-label';
    label.textContent = labelText;
    label.id = `field-label-${++infoSeq}`;
    head.append(label);
    input.setAttribute('aria-labelledby', label.id);
    input.addEventListener('input', () => onChange(input.valueAsNumber));
    wrapper.append(input, head);
    if (hint) {
      const button = document.createElement('button');
      button.type = 'button';
      button.className = 'hint-button';
      button.textContent = '?';
      button.setAttribute('aria-label', `${labelText}说明`);
      head.append(button);
      enhanceInfoButton(button, wrapper, () => hint);
    }
    return wrapper;
  }

  // ---------- 自定义下拉 ----------
  // 原生 <select> 仍是唯一数据源：这里只把它视觉隐藏，由浮层设置选中项并派发 change，
  // 因此既有的 .value 读取、change 监听、selectField(labelText, value, options, onChange) 调用点都不用改。
  let selectSeq = 0;
  let selectDismissersReady = false;
  const customSelects = new Map();

  function selectOptionList(select) {
    const options = select.options;
    if (options && typeof options.length === 'number') {
      return Array.from({ length: options.length }, (_, index) => options[index])
        .map(option => ({ value: option.value, label: option.textContent }));
    }
    // 极旧内核或模拟环境没有 options 集合时退回 DOM 子节点。
    return Array.from(select.children || [], child => ({ value: child.value, label: child.textContent }));
  }

  function selectOptionIndex(select) {
    const options = selectOptionList(select);
    const index = Number(select.selectedIndex);
    if (Number.isInteger(index) && index >= 0 && index < options.length) return index;
    const found = options.findIndex(option => option.value === select.value);
    if (found >= 0) return found;
    return options.length ? 0 : -1;
  }

  function dispatchSelectChange(select) {
    // 没有 Event 构造器的模拟环境直接跳过；真实 WebView 都有。
    if (typeof Event !== 'function') return;
    select.dispatchEvent(new Event('change', { bubbles: true }));
  }

  function paintCustomActive(entry) {
    for (const item of entry.items || []) item.node.classList.toggle('is-active', item.index === entry.active);
  }

  function syncCustomSelect(entry) {
    const options = selectOptionList(entry.select);
    const index = selectOptionIndex(entry.select);
    entry.value.textContent = index >= 0 ? options[index].label : (entry.select.value || '—');
    const disabled = !!entry.select.disabled;
    entry.trigger.disabled = disabled;
    if (disabled && entry.open) closeCustomSelect(entry);
  }

  // 统一同步入口：原生 select 被其他模块改写（方案列表、禁用态）后调用。
  function syncRegisteredSelects() {
    for (const entry of customSelects.values()) syncCustomSelect(entry);
  }

  function renderCustomOptions(entry) {
    const options = selectOptionList(entry.select);
    const index = selectOptionIndex(entry.select);
    entry.items = options.map((option, position) => {
      const node = document.createElement('li');
      node.className = 'select-option';
      node.setAttribute('role', 'option');
      node.setAttribute('aria-selected', String(position === index));
      node.textContent = option.label;
      if (position === index) node.classList.add('is-selected');
      node.addEventListener('click', event => { event?.stopPropagation?.(); chooseCustomOption(entry, position); });
      node.addEventListener('mousemove', () => { entry.active = position; paintCustomActive(entry); });
      return { node, index: position };
    });
    entry.list.replaceChildren(...entry.items.map(item => item.node));
    entry.active = index >= 0 ? index : 0;
    entry.value.textContent = index >= 0 ? options[index].label : (entry.select.value || '—');
    entry.trigger.disabled = !!entry.select.disabled;
    paintCustomActive(entry);
  }

  function closeCustomSelect(entry) {
    if (!entry.open) return;
    entry.open = false;
    entry.list.hidden = true;
    entry.trigger.setAttribute('aria-expanded', 'false');
    entry.trigger.classList.remove('is-open');
  }

  function closeAllCustomSelects(except = null) {
    for (const entry of customSelects.values()) if (entry !== except) closeCustomSelect(entry);
  }

  function openCustomSelect(entry) {
    if (entry.open || entry.select.disabled) return;
    closeAllCustomSelects(entry);
    // 每次展开都按原生 option 重建列表：动态选项（方案列表、分组成员）不会显示成旧值。
    renderCustomOptions(entry);
    entry.list.hidden = false;
    entry.open = true;
    entry.trigger.setAttribute('aria-expanded', 'true');
    entry.trigger.classList.add('is-open');
    ensureSelectDismissers();
    const item = entry.items?.[entry.active];
    if (item?.node?.scrollIntoView) item.node.scrollIntoView({ block: 'nearest' });
  }

  function toggleCustomSelect(entry) {
    if (entry.open) closeCustomSelect(entry);
    else openCustomSelect(entry);
  }

  // 选中：只驱动原生 select，随后派发 change，既有监听器照常工作。
  function chooseCustomOption(entry, position) {
    const select = entry.select;
    const options = selectOptionList(select);
    if (!options[position]) { closeCustomSelect(entry); return; }
    if (select.options && select.options[position]) select.selectedIndex = position;
    else {
      Array.from(select.children || []).forEach((child, index) => { child.selected = index === position; });
      select.value = options[position].value;
    }
    syncCustomSelect(entry);
    closeCustomSelect(entry);
    dispatchSelectChange(select);
    if (typeof entry.trigger.focus === 'function') entry.trigger.focus();
  }

  function onCustomSelectKeydown(entry, event) {
    const key = event?.key;
    if (!key) return;
    if (key === 'Tab') { closeCustomSelect(entry); return; }
    if (key === 'Escape') {
      if (!entry.open) return;
      event.preventDefault?.();
      closeCustomSelect(entry);
      return;
    }
    if (key === 'Enter' || key === ' ' || key === 'Spacebar') {
      event.preventDefault?.();
      if (entry.open) chooseCustomOption(entry, entry.active);
      else openCustomSelect(entry);
      return;
    }
    if (key === 'ArrowDown' || key === 'ArrowUp') {
      event.preventDefault?.();
      if (!entry.open) { openCustomSelect(entry); return; }
      const count = entry.items?.length || 0;
      if (!count) return;
      entry.active = (entry.active + (key === 'ArrowDown' ? 1 : -1) + count) % count;
      paintCustomActive(entry);
      const item = entry.items[entry.active];
      if (item?.node?.scrollIntoView) item.node.scrollIntoView({ block: 'nearest' });
      return;
    }
    if ((key === 'Home' || key === 'End') && entry.open) {
      const count = entry.items?.length || 0;
      if (!count) return;
      event.preventDefault?.();
      entry.active = key === 'Home' ? 0 : count - 1;
      paintCustomActive(entry);
    }
  }

  // "点击外部关闭"只在第一次展开时注册一次全局监听；没有 document.addEventListener 的环境
  // （模拟/预览）直接跳过，那里仍可用 Esc 或再次点击触发器关闭。
  function ensureSelectDismissers() {
    if (selectDismissersReady || typeof document.addEventListener !== 'function') return;
    selectDismissersReady = true;
    document.addEventListener('pointerdown', event => {
      for (const entry of customSelects.values()) {
        if (!entry.open) continue;
        if (entry.wrapper.contains?.(event.target)) continue;
        closeCustomSelect(entry);
      }
    }, true);
  }

  function enhanceCustomSelect(select, options = {}) {
    if (!select || !options.wrapper || customSelects.has(select)) return customSelects.get(select) || null;
    let labelledBy = options.ariaLabelledBy || '';
    if (options.caption) {
      // 标题行与数字字段一致：左侧标签，右侧可选的「?」气泡。
      const head = document.createElement('div');
      head.className = 'field-head select-head';
      const caption = document.createElement('span');
      caption.className = 'select-caption';
      caption.id = `select-caption-${++selectSeq}`;
      caption.textContent = options.caption;
      head.append(caption);
      let hintButton = null;
      if (options.hint) {
        hintButton = document.createElement('button');
        hintButton.type = 'button';
        hintButton.className = 'hint-button';
        hintButton.textContent = '?';
        hintButton.setAttribute('aria-label', `${options.caption}说明`);
        head.append(hintButton);
      }
      options.wrapper.append(head);
      if (hintButton) enhanceInfoButton(hintButton, options.wrapper, () => options.hint);
      labelledBy = caption.id;
    }
    const trigger = document.createElement('button');
    trigger.type = 'button';
    trigger.className = 'select-trigger';
    trigger.setAttribute('aria-haspopup', 'listbox');
    trigger.setAttribute('aria-expanded', 'false');
    const value = document.createElement('span');
    value.className = 'select-value';
    value.id = `select-value-${++selectSeq}`;
    const caret = document.createElement('span');
    caret.className = 'select-caret';
    caret.setAttribute('aria-hidden', 'true');
    trigger.append(value, caret);
    if (labelledBy) trigger.setAttribute('aria-labelledby', `${labelledBy} ${value.id}`);
    const list = document.createElement('ul');
    list.className = 'select-list';
    list.setAttribute('role', 'listbox');
    list.tabIndex = -1;
    list.hidden = true;
    if (labelledBy) list.setAttribute('aria-labelledby', labelledBy);
    options.wrapper.append(trigger, list);
    const entry = { select, wrapper: options.wrapper, trigger, value, list, items: [], open: false, active: 0, observer: null };
    trigger.addEventListener('click', event => { event?.stopPropagation?.(); toggleCustomSelect(entry); });
    trigger.addEventListener('keydown', event => onCustomSelectKeydown(entry, event));
    customSelects.set(select, entry);
    syncCustomSelect(entry);
    if (typeof MutationObserver === 'function') {
      // 选项被重建或 disabled 变化时自动刷新显示。
      entry.observer = new MutationObserver(() => { if (entry.open) renderCustomOptions(entry); else syncCustomSelect(entry); });
      entry.observer.observe(select, { childList: true, subtree: true, attributes: true, attributeFilter: ['disabled', 'selected'] });
    }
    return entry;
  }

  function selectField(labelText, value, options, onChange, hint) {
    const wrapper = document.createElement('div');
    wrapper.className = 'form-field select-field';
    const select = document.createElement('select');
    select.className = 'select-native';
    options.forEach(([key, text]) => { const option = document.createElement('option'); option.value = key; option.textContent = text; option.selected = key === value; select.append(option); });
    select.addEventListener('change', () => onChange(select.value));
    // 原生 select 必须是第一个子节点：既有模拟测试依赖 children[0] 就是它。
    wrapper.append(select);
    enhanceCustomSelect(select, { wrapper, caption: labelText, hint });
    return wrapper;
  }

  function collectConfig(section, outputId) {
    const config = { ...state.savedConfig };
    // 深拷贝 outputs/groups，后续并联重排不能改到 state.savedConfig 里的对象。
    config.outputs = (config.outputs || []).map(output => ({ ...output }));
    config.groups = (config.groups || []).map(group => ({
      ...group, outputs: [...group.outputs], curve: group.curve.map(point => [...point])
    }));
    let regrouped = false;
    if (section === 'ntc') {
      config.overTempC = document.getElementById('over-temp').valueAsNumber;
      config.ntcSupplyMv = document.getElementById('ntc-supply').valueAsNumber;
    } else if (section === 'outputs') {
      const draft = state.config.outputs.find(output => output.id === outputId);
      if (!draft) throw new Error('请先选择要设置的输出接口。');
      config.outputs = config.outputs.map(output => output.id === outputId ? draft : output);
      const special = cloneSpecial(state.outputSpecial[outputId]);
      if (special?.kind === 'parallel') {
        // 两口并用：一个负载供电并联到两个口；另一个口同步成供电口并合入同一组。
        const partnerId = pairOther(special.pair, outputId);
        if (!partnerId) throw new Error('两口并用还缺少并联接口，请选择另一个接口。');
        const partner = config.outputs.find(output => output.id === partnerId);
        if (!partner) throw new Error('并联接口无效。');
        if (special.control === 'none_pwm' && !['fan_a', 'fan_b'].includes(outputId)) {
          throw new Error('没有 PWM 的负载只能把风扇 A + 风扇 B 并联；有 PWM 的负载才能与水泵并联。');
        }
        if (!parallelPartnerChoices(outputId, special.control).some(item => item.id === partnerId)) {
          throw new Error('该并联组合不可用，请重新选择并联接口。');
        }
        const signalId = special.control === 'none_pwm' ? null
          : (special.signal === partnerId || special.signal === outputId ? special.signal : outputId);
        const nextSpecial = { ...special, signal: signalId, pair: [outputId, partnerId] };
        config.outputs = config.outputs.map(output => {
          if (output.id !== outputId && output.id !== partnerId) return output;
          return { ...output, mode: modeForSpecialPort(nextSpecial, output.id), frequencyHz: draft.frequencyHz };
        });
        const mainGroup = config.groups.find(group => group.outputs.includes(outputId));
        const partnerGroup = config.groups.find(group => group.outputs.includes(partnerId));
        const pairOnly = mainGroup === partnerGroup && mainGroup &&
          mainGroup.outputs.every(id => id === outputId || id === partnerId);
        if (!pairOnly) {
          const curve = (mainGroup || partnerGroup || { curve: [[25, 0], [35, 30], [60, 100]] })
            .curve.map(point => [...point]);
          config.groups = config.groups
            .map(group => groupWithOutputs(group, group.outputs.filter(id => id !== outputId && id !== partnerId)))
            .filter(group => group.outputs.length > 0);
          config.groups.push({
            id: nextGroupId(config.groups, `${outputId}_group`),
            outputs: [outputId, partnerId],
            // 有测速时用控制/测速口作为组测速输入；供电口没有 FG。
            tachOutput: nextSpecial.control === 'pwm_tach' ? signalId : null,
            curve
          });
          regrouped = true;
        } else if (mainGroup.tachOutput !== (nextSpecial.control === 'pwm_tach' ? signalId : mainGroup.tachOutput)) {
          mainGroup.tachOutput = nextSpecial.control === 'pwm_tach' ? signalId : null;
        }
      } else {
        const group = config.groups.find(item => item.outputs.includes(outputId));
        if (group.outputs.some(id => id !== outputId && config.outputs.find(output => output.id === id).frequencyHz !== draft.frequencyHz)) {
          const id = nextGroupId(config.groups, `${outputId}_group`);
          config.groups = config.groups.map(item => item === group ? groupWithOutputs(group, group.outputs.filter(id => id !== outputId)) : item);
          config.groups.push({ ...groupWithOutputs(group, [outputId]), id });
          regrouped = true;
        }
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
      const threeWireFan = output.mode === 'three_wire' && ['fan_a', 'fan_b'].includes(output.id);
      if (!threeWireFan && !['two_wire', 'four_wire', 'independent_pwm'].includes(output.mode)) {
        throw new Error(`${output.id} 的接线模式无效。`);
      }
      if (!Number.isInteger(output.frequencyHz) || output.frequencyHz < 1 || output.frequencyHz > 40000) throw new Error(`${output.id} 的频率需为 1–40000 Hz。`);
      if (!Number.isFinite(output.minStartPercent) || output.minStartPercent < 0 || output.minStartPercent > 100) throw new Error(`${output.id} 的启动占空比需为 0–100%。`);
      if (!Number.isInteger(output.ppr) || output.ppr < 1 || output.ppr > 16) throw new Error(`${output.id} 的 PPR 需为 1–16。`);
    }
    for (const group of config.groups) {
      const frequencies = new Set(group.outputs.map(id => config.outputs.find(output => output.id === id)?.frequencyHz));
      if (frequencies.size > 1) throw new Error(`分组 ${group.id} 内的 PWM 频率必须一致。`);
    }
    // 共用 FAN_EN 的约束提前在本地拦下：任一只风扇为两线/三线时，两只风扇必须同组，
    // 否则单改一只风扇后按频率自动拆组，会在设备端才收到 fan_en_group 拒绝。
    const choppedFan = config.outputs.find(output =>
      ['fan_a', 'fan_b'].includes(output.id) && EN_CHOPPING_MODES.includes(output.mode));
    if (choppedFan) {
      const fanGroup = id => config.groups.find(group => group.outputs.includes(id));
      if (fanGroup('fan_a') !== fanGroup('fan_b')) {
        throw new Error(`${FAN_EN_GROUP_ERROR} 请把风扇 A/B 的接线与 PWM 频率改成一致后一起保存。`);
      }
    }
    const snapshot = { schemaVersion: 1, deviceName: name, overTempC, ntcSupplyMv,
      outputs: config.outputs.map(({ id, mode, frequencyHz, minStartPercent, ppr }) => ({ id, mode, frequencyHz, minStartPercent, ppr })),
      groups: config.groups.map(group => ({ id: group.id, outputs: [...group.outputs], tachOutput: group.tachOutput, curve: group.curve.map(point => [...point]) })) };
    const byteLength = new TextEncoder().encode(JSON.stringify(snapshot)).length;
    if (byteLength > 4096) throw new Error('配置 JSON 超过 CONFIG 特征的 4096 字节上限。');
    return { config: snapshot, regrouped };
  }

  async function updateConfig(task, report = true, propagate = false) {
    if (!state.connected || state.configBusy || state.authPending || state.disconnecting) {
      if (propagate) throw new Error('设备未连接或正忙，请稍后再试。');
      return;
    }
    const connection = state.connected;
    const active = () => state.connected === connection && !state.disconnecting;
    state.configBusy = true;
    updateConfigAvailability();
    updateNetworkAvailability();
    try { await task(active); }
    catch (error) {
      if (propagate) throw error;
      // 设备拒绝配置时把错误码（如 fan_en_group）翻译成可读文案。
      if (report && active()) showError(describeDeviceError(error.message));
    } finally {
      state.configBusy = false;
      updateConfigAvailability();
      updateNetworkAvailability();
      if (state.connected && state.connected !== connection) void readConfig(false);
      else thermal?.onConfigAvailable();
    }
  }

  async function confirmOutputSettings(active, outputs) {
    const expected = (Array.isArray(outputs) ? outputs : [outputs]).filter(Boolean);
    for (let attempt = 0; attempt < 3 && active(); attempt++) {
      if (attempt) await new Promise(resolve => setTimeout(resolve, 150));
      if (!active()) return;
      const applied = await nativeRequest('readConfig');
      if (!active()) return;
      if (expected.every(output => {
        const actual = applied?.outputs?.find(item => item.id === output.id);
        return actual && outputSignature(actual) === outputSignature(output);
      })) return;
    }
    if (active()) throw new Error('设备尚未确认接口设置，请重新读取配置后重试。');
  }

  function saveConfig(section) {
    if (thermal?.hasTemporaryControl() || state.detectingOutput) return;
    clearError();
    const outputId = state.outputId;
    return updateConfig(async active => {
      if (!state.savedConfig) throw new Error('请先读取设备配置，再保存修改。');
      const { config, regrouped } = collectConfig(section, outputId);
      const frequencyChanged = section === 'outputs' && config.outputs.some((output, index) =>
        output.frequencyHz !== state.savedConfig.outputs[index].frequencyHz);
      const special = cloneSpecial(state.outputSpecial[outputId]);
      const partnerId = section === 'outputs' && special?.kind === 'parallel' ? pairOther(special.pair, outputId) : null;
      const partnerOutput = partnerId ? config.outputs.find(item => item.id === partnerId) : null;
      const output = section === 'outputs' ? config.outputs.find(item => item.id === outputId) : null;
      const wasPartnerConfigured = partnerId ? configuredOutputs().some(item => item.id === partnerId) : null;
      await nativeRequest('saveConfig', { config });
      if (!active()) return;
      let setupRecordSaved = true;
      if (section === 'outputs') {
        const setup = { ...state.outputSetup };
        // 主接口记录：基础指纹 + 满速转速 + 特殊接线标记；两口并用时同时更新供电口记录。
        setup[outputId] = setupFingerprint(output, state.outputRpm[outputId], special);
        if (partnerOutput) {
          const partnerSpecial = { ...special, pair: [outputId, partnerId] };
          setup[partnerId] = setupFingerprint(partnerOutput, state.outputRpm[partnerId], partnerSpecial);
        }
        // 取消/换掉两口并用时，清掉旧并联口残留的“并联供电口”记录，避免下次打开还显示旧配对。
        const previousSpecial = parseSetupRecord(state.outputSetup[outputId])?.special;
        if (previousSpecial?.kind === 'parallel') {
          const oldPartner = pairOther(previousSpecial.pair, outputId);
          if (oldPartner && oldPartner !== partnerId) {
            const oldOutput = config.outputs.find(item => item.id === oldPartner);
            if (oldOutput) setup[oldPartner] = setupFingerprint(oldOutput, state.outputRpm[oldPartner], null);
          }
        }
        // 修改频率后固件会自动重启。提前记录已获 GATT 回执的设置，重连后仍需匹配实际配置。
        const setupStored = nativeRequest('saveOutputSetup', { deviceId: state.connected.id, outputs: setup })
          .then(() => true, () => false);
        await confirmOutputSettings(active, [output, partnerOutput]);
        if (!active()) return;
        const wasConfigured = configuredOutputs().some(item => item.id === outputId);
        state.savedConfig = config;
        state.outputSetup = setup;
        restoreOutputSetupRecords(config.outputs);
        if (partnerOutput) {
          state.config.outputs = state.config.outputs.map(item =>
            item.id === partnerId ? { ...partnerOutput } : item);
        }
        if (regrouped || !wasConfigured || (partnerId && !wasPartnerConfigured)) resetCurveEditor();
        setupRecordSaved = await setupStored;
        if (!active()) return;
      } else {
        state.savedConfig = config;
        if (section === 'curves') resetCurveEditor();
      }
      const messages = [section === 'outputs' ? '设备已确认接口设置。' : '设备已接受配置，正在保存。'];
      if (regrouped) messages.push(partnerId ? '两个并联接口已并入同一组。' : '该接口已按频率单独分组。');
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
      restoreOutputSetupRecords(config.outputs);
      applyDraft(config);
      if (state.status) renderStatus(state.status);
      if (manual) showToast('已读取设备配置');
    }, manual);
  }

  function applyDraft(config) {
    state.config = { ...config, outputs: config.outputs.map(output => ({ ...output })) };
    renderConfig();
  }

  // 记录用的特殊接线标记：只有与给定接口当前 mode 一致时才写入本机指纹，避免过期草稿污染记录。
  function recordSpecialFor(output) {
    const special = state.outputSpecial[output.id] || null;
    if (!isSpecialSetup(special)) return null;
    return modeForSpecialPort(special, output.id) === output.mode ? cloneSpecial(special) : null;
  }

  async function persistDetectedRpm(outputId, value) {
    const savedOutput = state.savedConfig?.outputs.find(item => item.id === outputId);
    if (!savedOutput || !state.connected || state.configBusy) return false;
    const setup = {
      ...state.outputSetup,
      [outputId]: setupFingerprint(savedOutput, value, recordSpecialFor(savedOutput))
    };
    try {
      await nativeRequest('saveOutputSetup', { deviceId: state.connected.id, outputs: setup });
      state.outputSetup = setup;
      restoreOutputSetupRecords(state.savedConfig.outputs);
      return true;
    } catch (_) { return false; }
  }

  // ———— 检测转速：带测速的风扇走固件自检；水泵（或无法自检的口）临时写 100% 曲线再恢复原曲线 ————
  async function detectFanRpm(outputId) {
    state.detectMessage = '正在满速自检，约 10 秒…';
    syncDetectControls?.();
    await nativeRequest('setTemporaryFan', { mode: 'self_test', output: outputId });
    const deadline = Date.now() + 16000;
    while (Date.now() < deadline) {
      if (!state.connected) throw new Error('蓝牙已断开，检测已停止。');
      await nativeRequest('readStatus');
      const temporary = state.status?.temporaryFan;
      if (temporary?.state === 'running') {
        const seconds = Number.isFinite(temporary.remainingSeconds)
          ? Math.max(0, Math.ceil(temporary.remainingSeconds)) : '—';
        state.detectMessage = `正在满速自检，剩余 ${seconds} 秒…`;
        syncDetectControls?.();
      }
      if (temporary?.state === 'completed') {
        if (Number.isFinite(temporary.maxRpm) && temporary.maxRpm > 0) return temporary.maxRpm;
        throw new Error('未读到测速信号，请检查接线与 PPR。');
      }
      if (temporary?.state === 'stopped') throw new Error('自检被设备提前结束，请检查故障或连接。');
      await new Promise(resolve => setTimeout(resolve, 500));
    }
    await nativeRequest('setTemporaryFan', { mode: 'stop' }).catch(() => {});
    throw new Error('自检超时，未读到测速结果。');
  }

  async function detectPumpRpm(outputId) {
    if (!state.savedConfig) throw new Error('请先读取设备配置。');
    const original = JSON.parse(JSON.stringify(state.savedConfig));
    const group = original.groups.find(item => item.outputs.includes(outputId));
    if (!group) throw new Error('未找到该接口的分组。');
    const forced = JSON.parse(JSON.stringify(original));
    const forcedGroup = forced.groups.find(item => item.id === group.id);
    forcedGroup.curve = [[0, 100], [90, 100]];
    state.detectMessage = '正在临时全速运行，约 3 秒…';
    syncDetectControls?.();
    let best = 0;
    let restoreError = null;
    try {
      await nativeRequest('saveConfig', { config: forced });
      // 轮询约 4 秒（10 × 400ms）；用次数而不是 Date.now，保证测试的模拟计时器也能走完。
      for (let poll = 0; poll < 10; poll += 1) {
        if (!state.connected) throw new Error('蓝牙已断开，检测已停止。');
        await nativeRequest('readStatus');
        const rpm = state.status?.outputs?.[outputId]?.rpm;
        if (Number.isFinite(rpm) && rpm > best) best = rpm;
        state.detectMessage = `正在读取转速，当前最高 ${best || '—'} RPM…`;
        syncDetectControls?.();
        await new Promise(resolve => setTimeout(resolve, 400));
      }
    } finally {
      // 无论成败都恢复原曲线；恢复失败要重试并醒目提示，避免设备停在 100%。
      for (let attempt = 0; attempt < 3 && !restoreError; attempt++) {
        if (!state.connected) { restoreError = new Error('蓝牙已断开，原曲线可能未恢复，请重新连接后检查。'); break; }
        try {
          await nativeRequest('saveConfig', { config: original });
          const readBack = await nativeRequest('readConfig');
          const same = JSON.stringify((readBack?.groups || []).map(g => ({ id: g.id, curve: g.curve }))) ===
            JSON.stringify(original.groups.map(g => ({ id: g.id, curve: g.curve })));
          if (!same) throw new Error('回读曲线不一致。');
          restoreError = null;
          break;
        } catch (error) {
          restoreError = attempt === 2 ? error : null;
          if (!restoreError) await new Promise(resolve => setTimeout(resolve, 300));
        }
      }
      if (restoreError) throw new Error('恢复原曲线失败！请立即重新连接设备并检查调速曲线。');
    }
    if (!(best > 0)) throw new Error('未读到测速信号，请检查接线与 PPR。');
    return best;
  }

  async function detectOutputRpm(outputId, options = {}) {
    if (state.detectingOutput) return;
    const output = state.savedConfig?.outputs.find(item => item.id === outputId);
    if (!state.connected || !output) { showError('请先连接设备并读取配置。'); return; }
    if (!options.tachCapable?.()) { showError('当前接线没有测速信号，无法自动检测；可手填铭牌满速。'); return; }
    const faults = Array.isArray(state.status?.faults) ? state.status.faults : [];
    if (faults.length) { showError('设备当前有故障，请先处理故障再检测转速。'); return; }
    const fanSelfTest = ['fan_a', 'fan_b'].includes(outputId) && ['three_wire', 'four_wire'].includes(output.mode);
    state.detectingOutput = outputId;
    state.detectMessage = '正在准备检测…';
    updateConfigAvailability();
    syncDetectControls?.();
    try {
      const value = fanSelfTest ? await detectFanRpm(outputId) : await detectPumpRpm(outputId);
      state.detectMessage = `检测完成：满速 ${value} RPM`;
      options.onFilled?.(value);
      const persisted = await persistDetectedRpm(outputId, value);
      updateConfigAvailability();
      showToast(persisted
        ? `检测到满速 ${value} RPM，已填入并记录到本机。`
        : `检测到满速 ${value} RPM，已填入；保存输出设置后记录到本机。`);
    } catch (error) {
      state.detectMessage = `检测失败：${error.message}`;
      showError(error.message);
    } finally {
      state.detectingOutput = null;
      updateConfigAvailability();
      syncDetectControls?.();
    }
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
    if (!wifi || wifi.enabled === enabled || state.wifiBusy || state.authPending || state.disconnecting ||
        thermal?.hasTemporaryControl()) {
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
      if (enabled && state.detail === 'ota') void refreshHotspotWifiState(true);
      else if (!enabled) void releaseHotspotWifi();
    } catch (error) { showError(error.message); }
    finally { state.wifiBusy = false; updateNetworkAvailability(); }
  }

  function updateFirmwarePicker(name, detail) {
    document.getElementById('firmware-name').textContent = name;
    document.getElementById('firmware-size').textContent = detail;
  }

  // 在线固件下载完成后，直接把它显示在下方「固件」文件组件里；用户点「上传固件」继续。
  function selectOnlineFirmware(artifact) {
    if (!artifact || artifact.downloaded !== true || artifact.compatible !== true) return;
    state.firmwareSource = 'online';
    state.downloadedFirmware = { version: artifact.version, size: Number(artifact.size) || 0 };
    state.file = {
      online: true, version: artifact.version, size: Number(artifact.size) || 0,
      name: `firmware-${artifact.version}.bin`
    };
    document.getElementById('firmware-file').value = '';
    updateFirmwarePicker(`固件 ${artifact.version}（在线已下载）`,
      `${(Number(artifact.size) / 1024).toFixed(1)} KiB · 已下载到手机，点「上传固件」继续`);
    document.getElementById('ota-result').hidden = true;
    updateNetworkAvailability();
  }

  function clearFirmwareSelection() {
    state.firmwareSource = null;
    state.file = null;
    const input = document.getElementById('firmware-file');
    if (input) input.value = '';
    updateFirmwarePicker('选择固件文件', '仅支持 .bin 文件，不会上传到公网');
    updateNetworkAvailability();
  }

  function setSelectedFile(file) {
    document.getElementById('firmware-file').value = '';
    if (!file) {
      // 取消选择：有已下载的在线固件就恢复显示，否则清空。
      const artifact = state.updateState?.firmware;
      if (artifact?.downloaded === true && artifact.compatible === true &&
          state.uploadedFirmwareKey !== `${artifact.version}:0`) {
        selectOnlineFirmware(artifact);
      } else {
        clearFirmwareSelection();
      }
      return;
    }
    if (!file.name.toLowerCase().endsWith('.bin')) { showOtaResult('请选择 .bin 固件镜像。', true); return; }
    if (file.size <= 0 || file.size > 1966080) { showOtaResult('固件大小需大于 0 且不超过 1,966,080 字节（1.875 MiB）。', true); return; }
    state.firmwareSource = 'local';
    state.file = file;
    updateFirmwarePicker(file.name, `${(file.size / 1024).toFixed(1)} KiB · 仅在本机处理`);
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
    if (state.authPending || state.wifiBusy || state.configBusy || state.disconnecting || thermal?.hasTemporaryControl()) return;
    clearError();
    const artifact = state.updateState?.firmware;
    const online = state.firmwareSource === 'online' && state.file?.online === true;
    const file = online ? null : state.file;
    const connection = state.connected;
    const ipv4 = wifiEndpoint();
    if (online && (!artifact || artifact.revision !== 0 || artifact.compatible !== true || artifact.downloaded !== true)) {
      return updateMessage('firmware-update-message', '在线固件尚未下载完成，请先下载。');
    }
    if (!online && (!file || file.size <= 0 || file.size > 1966080 || !file.name.toLowerCase().endsWith('.bin'))) {
      return showOtaResult('请先在「固件」中选择有效的 .bin 文件（最大 1,966,080 字节）。', true);
    }
    if (!connection) return showOtaResult('请先通过蓝牙配对并连接设备。', true);
    if (!ipv4) return showOtaResult('请先在上方开启设备热点并点「连接热点」。', true);
    state.authPending = true;
    updateConfigAvailability();
    updateNetworkAvailability();
    document.getElementById('ota-result').hidden = true;
    document.getElementById('ota-progress-wrap').hidden = false;
    document.getElementById('ota-progress').value = 0;
    document.getElementById('ota-progress-value').textContent = '0%';
    document.getElementById('ota-progress-label').textContent = '准备申请上传授权';
    let stage = online ? '检查已下载固件' : '读取固件文件';
    logOtaStage('开始升级');
    try {
      const base64 = online ? null : toBase64(await file.arrayBuffer());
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
      state.uploadCancelled = false;
      document.getElementById('ota-progress-label').textContent = '正在通过 Wi-Fi 上传';
      // 从这里开始字节在发送：允许中止，直到进度到达 100%（进入设备刷写阶段）。
      setUploadPhase('transfer');
      const result = online
        ? await updateRequest('uploadDownloadedFirmware', { ipv4, token, version: artifact.version, revision: 0 })
        : await nativeRequest('uploadFirmware', { ipv4, fileName: file.name, base64, token });
      logOtaStage('收到上传成功回执');
      if (online) {
        state.uploadedFirmwareKey = `${artifact.version}:0`;
        updateMessage('firmware-update-message', result?.message || '设备已接收在线固件并将重启。请重新连接，核对固件版本。');
      }
      // 上传完成后清空「固件」组件；在线固件仍保留“已上传”提示。
      clearFirmwareSelection();
      showOtaResult(result?.message || '设备已接收固件并将重启。请重新连接，核对固件版本。');
      document.getElementById('ota-progress').value = 100;
      document.getElementById('ota-progress-value').textContent = '100%';
      document.getElementById('ota-progress-label').textContent = '上传完成';
      setUploadPhase('flushing');
    } catch (error) {
      logOtaStage(`${stage}${state.uploadCancelled ? '已取消' : '失败'}`);
      if (state.uploadCancelled) {
        document.getElementById('ota-progress-label').textContent = '已停止传输';
        showOtaResult('已停止传输，可重新选择固件再次升级。');
      } else {
        document.getElementById('ota-progress-label').textContent = '升级未完成';
        const message = error.message === 'OTA_AUTH_REQUIRED' ? 'OTA 授权已失效，请重新申请后上传。' : error.message;
        showOtaResult(`${message} 可在设置 → 诊断日志中查看和导出记录。`, true);
      }
    } finally {
      state.authPending = false;
      state.uploadCancelled = false;
      setUploadPhase('idle');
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
    if (state.disconnecting) return;
    // 手动断开会话后本次页面不再自动连接；下次打开 App 才重新尝试。
    state.autoConnectSuppressed = true;
    cancelAutoConnect();
    state.disconnecting = true;
    updateConfigAvailability();
    updateNetworkAvailability();
    try { await nativeRequest('disconnect'); }
    catch (error) { showError(error.message); }
    finally {
      state.disconnecting = false;
      updateConfigAvailability();
      updateNetworkAvailability();
    }
  }

  document.getElementById('scan-button').addEventListener('click', async () => {
    state.autoConnectSuppressed = true;
    cancelAutoConnect();
    setAutoConnectStatus('');
    clearError(); state.scanStarted = true; state.devices.clear(); renderDevices();
    try {
      await nativeRequest('scan');
      setTimeout(() => { if (!state.connected) nativeRequest('stopScan').catch(() => {}); }, 12000);
    } catch (error) { showError(error.message); }
  });
  document.getElementById('disconnect-button').addEventListener('click', disconnect);
  document.getElementById('read-config-button').addEventListener('click', () => readConfig(true));
  document.getElementById('save-config-button').addEventListener('click', () => saveConfig('ntc'));
  document.getElementById('save-config-button-bottom').addEventListener('click', () => saveConfig('outputs'));
  document.getElementById('save-curves-button').addEventListener('click', () => saveConfig('curves'));
  document.getElementById('add-group-button').addEventListener('click', () => {
    const id = nextGroupId([...state.savedConfig.groups, ...state.curveGroups], 'group');
    state.curveGroups.push({ id, outputs: [], tachOutput: null, curve: [[25, 0], [60, 100]] });
    renderGroups();
  });
  // 输出分组标题右侧的「?」：两线/三线共用供电与分组约束的原理性说明。
  const fanEnInfoButton = document.getElementById('fan-en-info');
  if (fanEnInfoButton) enhanceInfoButton(fanEnInfoButton, fanEnInfoButton.parentElement, fanEnHintText);
  document.getElementById('wifi-toggle').addEventListener('change', event => setWifiHotspot(event.currentTarget.checked));
  document.getElementById('hotspot-wifi-connect').addEventListener('click', () => { void connectHotspotWifi(); });
  document.getElementById('hotspot-wifi-settings').addEventListener('click', () => {
    nativeRequest('openWifiSettings').catch(error => showError(error.message));
  });
  document.getElementById('refresh-logs').addEventListener('click', loadLogs);
  document.getElementById('export-logs').addEventListener('click', exportLogs);
  document.getElementById('firmware-file').addEventListener('change', event => setSelectedFile(event.target.files?.[0] || null));
  document.getElementById('ota-button').addEventListener('click', authorizeAndUpload);
  document.getElementById('ota-cancel-button').addEventListener('click', () => { void requestCancelUpload(); });
  // APK 与 HTML 各自检查、各自加载态；原生只发一次 checkUpdates，但只重绘被点击的行。
  for (const kind of ['apk', 'html']) {
    document.getElementById(`${kind}-check`).addEventListener('click', () => {
      void checkOnlineUpdates(kind).catch(() => {});
    });
  }
  document.getElementById('apk-download').addEventListener('click', () => {
    void downloadOnlineUpdate('apk', state.updateState?.apk);
  });
  document.getElementById('apk-install').addEventListener('click', installDownloadedApk);
  for (const source of ['update', 'banner', 'dialog']) {
    document.getElementById(`html-${source}-apply`).addEventListener('click', () => chooseHtmlUpdate('applyHtmlUpdate'));
    document.getElementById(`html-${source}-defer`).addEventListener('click', () => chooseHtmlUpdate('deferHtmlUpdate'));
  }
  document.getElementById('html-update-dialog').addEventListener('close', renderHtmlUpdatePrompt);
  document.getElementById('firmware-check').addEventListener('click', () => { void checkOnlineUpdates().catch(() => {}); });
  document.getElementById('firmware-download').addEventListener('click', () => {
    void downloadOnlineUpdate('firmware', state.updateState?.firmware);
  });
  document.getElementById('firmware-redownload').addEventListener('click', () => {
    void downloadOnlineUpdate('firmware', state.updateState?.firmware, true);
  });
  for (const id of ['reboot-enabled', 'reboot-mode', 'reboot-weekday', 'reboot-time']) {
    document.getElementById(id).addEventListener(
      id === 'reboot-enabled' || id === 'reboot-mode' ? 'change' : 'input',
      () => { state.reboot.dirty = true; renderRebootPanel(); }
    );
  }
  document.getElementById('reboot-save').addEventListener('click', () => { void saveRebootSchedule(); });
  document.getElementById('reboot-now').addEventListener('click', requestRebootNow);

  document.getElementById('home-link').addEventListener('click', event => {
    event.preventDefault();
    showView(HOME_VIEW, { focus: true });
  });
  for (const button of document.querySelectorAll('[data-open-detail]')) {
    const parentView = button.dataset.openView || button.closest('.view').id.slice('view-'.length);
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

  for (const button of document.querySelectorAll('[data-copy-target]')) {
    button.addEventListener('click', () => { void copyCredential(button); });
  }

  // 左右滑动切换相邻视图：拖动期间两页跟手，松手后补完或回弹。
  // 轴锁定前不 preventDefault（纵向滚动优先）；锁定为横向后才阻止滚动，并开始跟手位移动画。
  let swipeGesture = null;

  function swipeIgnored(target) {
    // 只认带 closest 的元素；没有 closest 的目标（如模拟环境）按可翻页处理。
    return !!target?.closest?.(SWIPE_IGNORE_SELECTOR);
  }

  function gestureNow() {
    return typeof performance !== 'undefined' && typeof performance.now === 'function' ? performance.now() : Date.now();
  }

  // 记录横向速度，松手时用于“快速轻扫”判定（px/ms，负值表示向左）。
  // 忽略间隔过短的采样：真实触摸事件约 8–16 ms 一次，这样可避免单帧噪声把轻点误判成甩动。
  function sampleSwipeVelocity(gesture, clientX) {
    const now = gestureNow();
    const elapsed = now - gesture.lastTime;
    if (elapsed >= 8) gesture.velocity = (clientX - gesture.lastX) / elapsed;
    gesture.lastX = clientX;
    gesture.lastTime = now;
  }

  function onSwipeStart(event) {
    cancelViewSlide();
    const touch = event.touches.length === 1 ? event.touches[0] : null;
    swipeGesture = touch ? {
      x: touch.clientX, y: touch.clientY, lastX: touch.clientX, lastTime: gestureNow(), velocity: 0,
      axis: null, ignored: swipeIgnored(event.target), slide: null, offset: 0
    } : null;
  }

  function onSwipeMove(event) {
    const gesture = swipeGesture;
    if (!gesture || gesture.ignored || event.touches.length !== 1) return;
    if (gesture.axis === 'y') return;
    const touch = event.touches[0];
    const dx = touch.clientX - gesture.x;
    const dy = touch.clientY - gesture.y;
    if (!gesture.axis) {
      if (Math.abs(dx) < SWIPE_AXIS_LOCK && Math.abs(dy) < SWIPE_AXIS_LOCK) return;
      // 先锁轴：横向位移明显大于纵向才翻页，否则把整段手势交给纵向滚动。
      gesture.axis = Math.abs(dx) > Math.abs(dy) * SWIPE_DIRECTION_RATIO ? 'x' : 'y';
      if (gesture.axis !== 'x') return;
      const step = dx < 0 ? 1 : -1;
      const target = VIEWS[VIEWS.indexOf(state.view) + step];
      gesture.slide = target ? beginViewSlide(target, step) : null;
      if (gesture.slide) {
        state.viewSlide = gesture.slide;
        offsetViewSlide(gesture.slide, 0);
      }
    }
    // 已锁定横向：阻止页面纵向滚动，让两页跟手。
    if (event.cancelable) event.preventDefault();
    sampleSwipeVelocity(gesture, touch.clientX);
    if (gesture.slide) {
      gesture.offset = Math.max(-gesture.slide.width, Math.min(gesture.slide.width, dx));
      offsetViewSlide(gesture.slide, gesture.offset);
    } else {
      // 首末页：没有相邻视图，只做阻尼位移，不插入不存在的页面。
      const from = viewPanel(state.view);
      if (from?.style) {
        from.style.transition = 'none';
        from.style.transform = `translate3d(${dx * 0.3}px,0,0)`;
      }
      gesture.offset = dx * 0.3;
    }
  }

  function onSwipeEnd(event) {
    const gesture = swipeGesture;
    swipeGesture = null;
    if (!gesture || gesture.ignored || gesture.axis !== 'x') {
      if (gesture?.slide) cancelViewSlide();
      return;
    }
    const touch = event.changedTouches?.[0];
    if (touch) sampleSwipeVelocity(gesture, touch.clientX);
    const slide = gesture.slide;
    if (!slide) { restoreViewStyles(); return; }
    // 方向以总位移为准；位移或速度任一超过阈值就补完到相邻页。
    const committed = Math.abs(gesture.offset) > slide.width * SWIPE_COMMIT_RATIO ||
      (Math.abs(gesture.velocity) > SWIPE_COMMIT_VELOCITY && Math.sign(gesture.velocity) === Math.sign(gesture.offset));
    if (!committed) { springBackViewSlide(slide); return; }
    // 关闭动态效果时直接切页，不播放补齐动画。
    const direction = slide.delta > 0 ? 1 : -1;
    const target = VIEWS[VIEWS.indexOf(state.view) + direction];
    if (prefersReducedMotion()) {
      cancelViewSlide();
      if (target) showView(target);
      return;
    }
    commitViewSlide(slide);
  }

  // 监听挂在内容区（main#top）上：顶栏、底部导航栏上的拖动不参与翻页。
  const swipeSurface = document.getElementById('top');
  swipeSurface.addEventListener('touchstart', onSwipeStart, { passive: true });
  // touchmove 需要非 passive，才能在锁定横向后阻止纵向滚动；未锁轴时不做任何阻止。
  swipeSurface.addEventListener('touchmove', onSwipeMove, { passive: false });
  swipeSurface.addEventListener('touchend', onSwipeEnd, { passive: true });
  swipeSurface.addEventListener('touchcancel', () => { swipeGesture = null; cancelViewSlide(); }, { passive: true });

  state.bridgeAvailable = !!(window.AndroidBridge?.invoke || window.webkit?.messageHandlers?.thermo);
  try {
    state.updateApiAvailable = typeof window.AndroidBridge?.invoke === 'function' &&
      window.AndroidBridge.updateApiVersion() === 1;
  } catch (_) { state.updateApiAvailable = false; }
  // 设备热点一键连接需要新 APK 的原生 Wi-Fi 桥接；旧壳按手动连接提示，不显示连接按钮。
  try {
    state.wifiApiAvailable = typeof window.AndroidBridge?.invoke === 'function' &&
      window.AndroidBridge.wifiApiVersion?.() === 1;
  } catch (_) { state.wifiApiAvailable = false; }
  state.hotspotWifi.supported = state.wifiApiAvailable;
  // 设备重启/定时重启需要新 APK；旧壳隐藏操作并提示更新应用。
  try {
    state.systemApiAvailable = typeof window.AndroidBridge?.invoke === 'function' &&
      window.AndroidBridge.systemApiVersion?.() === 1;
  } catch (_) { state.systemApiAvailable = false; }
  let thermalApiAvailable = false;
  try {
    thermalApiAvailable = typeof window.AndroidBridge?.invoke === 'function' && window.AndroidBridge.thermalApiVersion() === 1;
  } catch (_) { /* 旧 Android 与 iOS 壳仍可使用原有功能。 */ }
  // 记录接口由单独的原生版本号声明：旧壳可有 thermalApiVersion 却没有 fetchRecords。
  let recordsApiAvailable = false;
  try {
    recordsApiAvailable = typeof window.AndroidBridge?.invoke === 'function' && window.AndroidBridge.recordsApiVersion() === 1;
  } catch (_) { /* 旧 Android 壳没有记录接口，隐藏该面板。 */ }
  thermal = window.thermoThermalTools?.createUi({
    available: thermalApiAvailable, recordsAvailable: recordsApiAvailable, wifiEndpoint: () => wifiEndpoint(),
    document, state, request: nativeRequest, updateConfig, showToast, copyText,
    refresh() { updateConfigAvailability(); updateNetworkAvailability(); },
    onCapability() { if (state.detail === 'outputs') renderOutputs(); },
    isOutputConfigured: id => configuredOutputs().some(output => output.id === id),
    hasCurveDraft: () => JSON.stringify(state.curveGroups) !== JSON.stringify(savedVisibleGroups()),
    // 导入只填进曲线编辑器（草稿），保存由既有“保存调速曲线”完成。先整体校验分组 id，避免部分写入。
    fillCurveDraft(groups) {
      const targets = groups.map(group => {
        const target = state.curveGroups.find(item => item.id === group.id);
        if (!target) throw new Error(`当前曲线草稿没有分组 ${group.id}，无法导入。`);
        return [target, group.curve];
      });
      for (const [target, curve] of targets) target.curve = curve.map(point => [...point]);
      renderGroups();
    },
    acceptCurves(config) {
      // 曲线回读只刷新曲线编辑器，不覆盖其他页面中尚未保存的接线或温度草稿。
      state.savedConfig = config;
      state.config.groups = config.groups;
      resetCurveEditor();
    }
  });
  // 旧壳没有本机方案/导入所需的桥接动作时，隐藏曲线页工具条，避免留下点不动的按钮。
  if (!thermal) document.getElementById('curve-toolbar').hidden = true;
  window.thermoNativeResult = onNativeResult;
  window.thermoNativeEvent = onNativeEvent;
  // 其它模块（如 thermal-tools.js）改写原生 select 后，用它同步自定义下拉的显示。
  window.thermoSelects = Object.freeze({ sync: () => syncRegisteredSelects() });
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
    connectHotspot: (ssid, password, ipv4) => nativeRequest('connectHotspot', { ssid, password, ipv4 }),
    disconnectHotspot: () => nativeRequest('disconnectHotspot'),
    hotspotWifiState: ipv4 => nativeRequest('hotspotWifiState', { ipv4 }),
    openWifiSettings: () => nativeRequest('openWifiSettings'),
    rebootDevice: () => nativeRequest('rebootDevice'),
    setRebootSchedule: schedule => nativeRequest('setRebootSchedule', schedule),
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
  renderUpdateState(null);
  showView(state.view); applySafeAreaFallback();
  // 首帧渲染完再自动扫描连接，避免启动阶段和页面绘制抢主线程；不支持 rAF 的旧内核保持手动连接。
  state.autoConnectEnabled = state.bridgeAvailable && typeof window.requestAnimationFrame === 'function';
  if (state.autoConnectEnabled) {
    window.requestAnimationFrame(() => { startAutoConnect(); });
    // 从后台切回前台时，如果仍未连接再自动试一次（手动断开后不打扰）。
    if (typeof document.addEventListener === 'function') {
      document.addEventListener('visibilitychange', () => {
        if (document.visibilityState === 'visible') autoConnectOnForeground();
      });
    }
  }
  if (state.updateApiAvailable) void startOnlineUpdates();
})();
