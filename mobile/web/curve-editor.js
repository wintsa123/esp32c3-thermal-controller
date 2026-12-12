(() => {
  'use strict';

  const SVG_NS = 'http://www.w3.org/2000/svg';
  const VIEW_WIDTH = 410;
  const VIEW_HEIGHT = 214;
  const PLOT = { left: 37, right: 336, top: 28, bottom: 174 };
  const { left, right, top, bottom } = PLOT;
  const clamp = (value, min, max) => Math.max(min, Math.min(max, value));
  const within = (value, min, max) => Number.isFinite(value) && value >= min && value <= max;
  const lerp = (a, b, ratio) => a + (b - a) * ratio;
  const axisNumber = value => String(Number(value.toPrecision(5)));
  const byTemp = (a, b) => (Number.isFinite(a[0]) ? a[0] : Infinity)
    - (Number.isFinite(b[0]) ? b[0] : Infinity);

  // 工作温度 = 曲线最小（也是第一个）节点的温度，即风扇起转温度；固件没有独立字段与回差。
  // 曲线里的无效节点（温度非有限值）不参与，全部无效时返回 null（界面显示“—”）。
  function workingTemperature(curve) {
    let minimum = Infinity;
    for (const point of Array.isArray(curve) ? curve : []) {
      const temperature = point?.[0];
      if (typeof temperature === 'number' && Number.isFinite(temperature) && temperature < minimum) minimum = temperature;
    }
    return Number.isFinite(minimum) ? minimum : null;
  }

  function html(tag, className, text) {
    const element = document.createElement(tag);
    element.className = className ? `thermo-curve__${className}` : '';
    if (text !== undefined) element.textContent = text;
    return element;
  }

  function svgElement(tag, className, attributes, text) {
    const element = document.createElementNS(SVG_NS, tag);
    if (className) element.setAttribute('class', `thermo-curve__${className}`);
    for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
    if (text !== undefined) element.textContent = text;
    return element;
  }

  function labeled(text, control) {
    const label = html('label', 'field');
    label.append(html('span', '', text), control);
    return label;
  }

  function numberInput(min, max) {
    const input = html('input');
    // 负温区间使用通用键盘，避免部分手机的十进制键盘没有负号。
    Object.assign(input, { type: 'number', min, max, step: 'any', inputMode: min < 0 ? 'text' : 'decimal' });
    return input;
  }

  function button(className, text) {
    const element = html('button', className, text);
    element.type = 'button';
    return element;
  }

  function create(group, { minTemp, maxTemp, maxPoints = 16, rpmMax = null } = {}) {
    const range = maxTemp - minTemp;
    if (!Number.isFinite(minTemp) || !Number.isFinite(maxTemp) || !Number.isFinite(range) || range <= 0) {
      throw new RangeError('曲线需要有效且递增的温度上下限。');
    }
    if (!Number.isInteger(maxPoints) || maxPoints < 2 || maxPoints > 16) {
      throw new RangeError('曲线节点上限必须为 2–16 之间的整数。');
    }
    const curve = group?.curve;
    if (!Array.isArray(curve) || !curve.every(point => Array.isArray(point) && point.length === 2)) {
      throw new TypeError('group.curve 必须是 [温度, PWM] 节点数组。');
    }
    // 满速转速来自手机本机记录；有值时在右侧绘制 RPM 轴，并在节点列表里显示换算值。
    const fullRpm = Number.isFinite(rpmMax) && rpmMax > 0 ? rpmMax : null;
    const rpmOf = duty => fullRpm ? Math.round(fullRpm * clamp(duty, 0, 100) / 100) : null;

    const validTemp = value => within(value, minTemp, maxTemp);
    const validDuty = value => within(value, 0, 100);
    const taken = (temp, except) => curve.some(point => point !== except && point[0] === temp);
    const xOf = temp => lerp(left, right, (temp - minTemp) / range);
    const yOf = duty => lerp(bottom, top, duty / 100);
    const xToTemp = x => x <= left ? minTemp : x >= right ? maxTemp : lerp(minTemp, maxTemp, (x - left) / (right - left));
    const yToDuty = y => Math.round(100 * clamp((bottom - y) / (bottom - top), 0, 1));
    const snapTemp = temp => {
      // 半度网格之外，非整半度的两端也保留为可拖到的合法位置。
      const grid = Math.round(temp * 2) / 2;
      return [minTemp, maxTemp, grid].filter(validTemp)
        .reduce((best, value) => Math.abs(value - temp) < Math.abs(best - temp) ? value : best);
    };
    const position = ([temp, duty]) => ({
      x: xOf(clamp(Number.isFinite(temp) ? temp : minTemp, minTemp, maxTemp)),
      y: yOf(clamp(Number.isFinite(duty) ? duty : 0, 0, 100))
    });

    const root = document.createElement('section');
    root.className = 'thermo-curve';
    root.setAttribute('aria-label', `${group.id ? `${group.id}：` : ''}温度与 PWM 输出曲线`);
    const heading = html('div', 'heading');
    const count = html('span', 'count');
    heading.append(html('strong', '', '温度 → PWM 输出'), count);
    // 工作温度随曲线编辑实时更新：低于该温度输出 0%（停转），没有独立配置字段与回差。
    const working = html('p', 'working');
    working.setAttribute('aria-label', '工作温度（曲线起点）');
    const svg = svgElement('svg', 'chart', {
      viewBox: `0 0 ${VIEW_WIDTH} ${VIEW_HEIGHT}`, 'aria-hidden': 'true', focusable: 'false'
    });
    svg.append(svgElement('rect', 'plot', { x: left, y: top, width: right - left, height: bottom - top }));
    for (let i = 0; i <= 4; i += 1) {
      const x = lerp(left, right, i / 4);
      const y = lerp(bottom, top, i / 4);
      svg.append(
        svgElement('line', 'grid', { x1: x, x2: x, y1: top, y2: bottom }),
        svgElement('line', 'grid', { x1: left, x2: right, y1: y, y2: y }),
        svgElement('text', 'tick', { x, y: bottom + 17, 'text-anchor': 'middle' }, axisNumber(xToTemp(x))),
        svgElement('text', 'tick', { x: left - 8, y: y + 4, 'text-anchor': 'end' }, i * 25)
      );
      if (fullRpm) {
        svg.append(svgElement('text', 'tick rpm-tick', { x: right + 7, y: y + 4, 'text-anchor': 'start' },
          axisNumber(Math.round(fullRpm * i / 4))));
      }
    }
    svg.append(
      svgElement('text', 'axis', { x: left, y: 17 }, 'PWM 输出 (%)'),
      ...(fullRpm ? [svgElement('text', 'axis rpm-axis', { x: right + 7, y: 17, 'text-anchor': 'start' }, '转速 (RPM)')] : []),
      svgElement('text', 'axis', { x: right, y: VIEW_HEIGHT - 6, 'text-anchor': 'end' }, '温度 (°C)')
    );
    const line = svgElement('polyline', 'line', {});
    const markers = svgElement('g', '', {});
    svg.append(line, markers);

    const hint = html('p', 'hint', fullRpm
      ? `点空白添加，拖动节点调整；右侧为按满速 ${fullRpm} RPM 换算的预计转速。`
      : '点空白添加，拖动节点调整；也可在下方选点，输入数值后按回车或离开输入框。');
    const warning = html('p', 'warning');
    const message = html('p', 'message');
    warning.setAttribute('role', 'status');
    message.setAttribute('role', 'status');
    const select = html('select');
    const tempInput = numberInput(minTemp, maxTemp);
    const dutyInput = numberInput(0, 100);
    const fields = html('div', 'fields');
    fields.append(labeled('精确编辑节点', select), labeled('温度 (°C)', tempInput), labeled('PWM 输出 (%)', dutyInput));
    const actions = html('div', 'actions');
    const add = button('add', '添加节点');
    const remove = button('remove', '删除节点');
    actions.append(add, remove);
    root.append(heading, working, svg, hint, warning, fields, message, actions);

    let selected = curve.find(point => !validTemp(point[0]) || !validDuty(point[1])) ?? curve[0];
    let ordered = [];
    let preview = [];
    let gesture;

    function syncFields() {
      select.value = String(ordered.indexOf(selected));
      tempInput.disabled = dutyInput.disabled = !selected;
      tempInput.value = Number.isFinite(selected?.[0]) ? selected[0] : '';
      dutyInput.value = Number.isFinite(selected?.[1]) ? selected[1] : '';
      tempInput.setAttribute('aria-invalid', String(Boolean(selected && (!validTemp(selected[0]) || taken(selected[0], selected)))));
      dutyInput.setAttribute('aria-invalid', String(Boolean(selected && !validDuty(selected[1]))));
    }

    function render() {
      // 只对显示副本排序；挂载组件时不能改写任何旧配置。
      ordered = curve.slice().sort(byTemp);
      const invalid = point => !validTemp(point[0]) || !validDuty(point[1]) || taken(point[0], point);
      preview = ordered.filter(point => !invalid(point));
      const coordinates = preview.length
        ? [[minTemp, preview[0][1]], ...preview, [maxTemp, preview[preview.length - 1][1]]]
        : [];
      line.setAttribute('points', coordinates.map(([temp, duty]) => `${xOf(temp)},${yOf(duty)}`).join(' '));
      const dots = [...ordered.filter(point => point !== selected), ...ordered.filter(point => point === selected)];
      markers.replaceChildren(...dots.map(point => {
        const { x, y } = position(point);
        const dot = svgElement('circle', 'point', { cx: x, cy: y, r: point === selected ? 5.5 : 4.5 });
        dot.classList.toggle('is-selected', point === selected);
        dot.classList.toggle('is-invalid', invalid(point));
        return dot;
      }));
      const badCount = curve.length - preview.length;
      // 工作温度取曲线最小节点温度（配置要求温度严格递增，第一个节点就是最小节点）。
      const startTemperature = workingTemperature(preview);
      const startText = startTemperature === null ? '—' : `${axisNumber(startTemperature)} °C`;
      const workingText = startTemperature === null
        ? '工作温度 —（无有效曲线）'
        : `工作温度 ${startText} 起转（曲线起点）；低于 ${startText} 输出 0% 停转`;
      if (working.textContent !== workingText) working.textContent = workingText;
      const notes = [];
      if (curve.length < 2 || curve.length > maxPoints) notes.push(`需要 2–${maxPoints} 个节点。`);
      if (badCount) notes.push(`${badCount} 个节点越界、无效或温度重复。原值保留；虚圈标记的节点不参与预览，可在下方修正。`);
      if (warning.textContent !== notes.join('')) warning.textContent = notes.join('');
      count.textContent = `${curve.length} / ${maxPoints}`;
      select.replaceChildren(...ordered.map((point, index) => {
        const [temp, duty] = point.map(value => Number.isFinite(value) ? value : '无效');
        const rpmText = rpmOf(point[1]) !== null ? ` / ≈${rpmOf(point[1])} RPM` : '';
        const option = html('option', '', `${index + 1} · ${temp} °C / ${duty}%${rpmText}${invalid(point) ? '（需修正）' : ''}`);
        option.value = String(index);
        return option;
      }));
      select.disabled = !curve.length;
      add.disabled = curve.length >= maxPoints;
      remove.disabled = !selected || curve.length <= 2;
      syncFields();
    }

    function notify() {
      root.dispatchEvent(new CustomEvent('curvechange', { bubbles: true, detail: { group } }));
    }

    function update(point, temp, duty) {
      if (Object.is(point[0], temp) && Object.is(point[1], duty)) return false;
      point[0] = temp;
      point[1] = duty;
      curve.sort(byTemp);
      render();
      return true;
    }

    function addPoint(temp, duty) {
      if (curve.length >= maxPoints) {
        message.textContent = `最多 ${maxPoints} 个节点。`;
        return false;
      }
      if (taken(temp)) {
        message.textContent = '该温度已有节点，请选择其他位置或使用下方的添加按钮。';
        return false;
      }
      selected = [temp, duty];
      curve.push(selected);
      curve.sort(byTemp);
      message.textContent = '';
      render();
      return true;
    }

    function freeTemperature() {
      const stops = [...new Set([minTemp, ...curve.map(point => point[0]).filter(validTemp), maxTemp])].sort((a, b) => a - b);
      let best = minTemp;
      let width = 0;
      for (let i = 1; i < stops.length; i += 1) {
        const low = stops[i - 1];
        const high = stops[i];
        const middle = lerp(low, high, 0.5);
        if (high - low <= width || middle <= low || middle >= high) continue;
        const snapped = snapTemp(middle);
        best = snapped > low && snapped < high ? snapped : middle;
        width = high - low;
      }
      // 窄区间没有空余半度刻度时，仍可用精确温度添加或编辑。
      if (width > 0 || !taken(minTemp)) return best;
      if (!taken(maxTemp)) return maxTemp;
      return null;
    }

    function dutyAt(temp) {
      const upper = preview.findIndex(point => point[0] >= temp);
      if (upper < 0) return preview.length ? preview[preview.length - 1][1] : 0;
      if (upper === 0) return preview[0][1];
      const [low, high] = [preview[upper - 1], preview[upper]];
      return lerp(low[1], high[1], (temp - low[0]) / (high[0] - low[0]));
    }

    add.addEventListener('click', () => {
      const temp = freeTemperature();
      if (temp === null) message.textContent = '当前温度范围内没有可添加的位置。';
      else if (addPoint(temp, Math.round(dutyAt(temp)))) {
        tempInput.focus();
        notify();
      }
    });
    remove.addEventListener('click', () => {
      if (curve.length <= 2 || !selected) return;
      const slot = ordered.indexOf(selected);
      curve.splice(curve.indexOf(selected), 1);
      selected = ordered[slot + 1] ?? ordered[slot - 1];
      curve.sort(byTemp);
      message.textContent = '';
      render();
      if (remove.disabled) select.focus();
      notify();
    });
    select.addEventListener('change', () => {
      selected = ordered[Number(select.value)];
      message.textContent = '';
      render();
    });

    for (const [input, isTemp] of [[tempInput, true], [dutyInput, false]]) {
      const commit = () => {
        if (!selected) return;
        const prior = selected[isTemp ? 0 : 1];
        const value = input.valueAsNumber;
        if (value === prior) return;
        let error = '';
        if (isTemp && !validTemp(value)) error = `请输入 ${minTemp} 至 ${maxTemp} °C 的温度。`;
        else if (isTemp && taken(value, selected)) error = '该温度已有节点。';
        else if (!isTemp && !validDuty(value)) error = '请输入 0 至 100% 的 PWM 输出。';
        message.textContent = error;
        if (error) syncFields();
        else if (update(selected, isTemp ? value : selected[0], isTemp ? selected[1] : value)) notify();
      };
      input.addEventListener('input', () => { message.textContent = ''; });
      input.addEventListener('change', commit);
      input.addEventListener('keydown', event => {
        if (event.key !== 'Enter' || event.isComposing) return;
        event.preventDefault();
        commit();
      });
    }

    function location(event) {
      const matrix = svg.getScreenCTM();
      if (!matrix) return null;
      const cursor = svg.createSVGPoint();
      cursor.x = event.clientX;
      cursor.y = event.clientY;
      const local = cursor.matrixTransform(matrix.inverse());
      return Number.isFinite(local.x) && Number.isFinite(local.y) ? { local, cursor, matrix } : null;
    }

    function inPlot({ x, y }) {
      return x >= left && x <= right && y >= top && y <= bottom;
    }

    svg.addEventListener('pointerdown', event => {
      if (gesture || event.button !== 0 || !event.isPrimary) return;
      const active = document.activeElement;
      if (active === tempInput || active === dutyInput) active.blur();
      const coordinates = location(event);
      if (!coordinates) return;
      const { local, cursor, matrix } = coordinates;
      let nearest;
      // 命中半径用屏幕像素，缩小图表时手指仍能抓住节点。
      let distance = event.pointerType === 'mouse' ? 11 : 18;
      for (const point of ordered) {
        const { x, y } = position(point);
        const screen = svg.createSVGPoint();
        screen.x = x;
        screen.y = y;
        const center = screen.matrixTransform(matrix);
        const gap = Math.hypot(cursor.x - center.x, cursor.y - center.y);
        if (gap < distance || (gap === distance && point === selected)) {
          nearest = point;
          distance = gap;
        }
      }
      if (!nearest && !inPlot(local)) return;
      event.preventDefault();
      if (nearest) {
        selected = nearest;
        render();
      }
      message.textContent = '';
      gesture = {
        id: event.pointerId, cursor, local, point: nearest,
        origin: nearest && position(nearest), values: nearest && nearest.slice(), moved: false, changed: false
      };
      svg.setPointerCapture(event.pointerId);
    });

    function move(event) {
      if (!gesture || gesture.id !== event.pointerId) return;
      const coordinates = location(event);
      if (!coordinates) return;
      const { local, cursor } = coordinates;
      if (!gesture.moved && Math.hypot(cursor.x - gesture.cursor.x, cursor.y - gesture.cursor.y) < 3) return;
      gesture.moved = true;
      if (!gesture.point) return;
      const { point, origin, values } = gesture;
      const dx = local.x - gesture.local.x;
      const dy = local.y - gesture.local.y;
      const temp = Math.abs(dx) < 0.01 ? values[0] : snapTemp(xToTemp(origin.x + dx));
      const duty = Math.abs(dy) < 0.01 ? values[1] : yToDuty(origin.y + dy);
      const occupied = temp !== point[0] && taken(temp, point);
      message.textContent = occupied ? '该温度已有节点，当前节点的温度未改变。' : '';
      if (update(point, occupied ? point[0] : temp, duty)) gesture.changed = true;
    }

    function finish(event) {
      if (gesture?.id !== event.pointerId) return;
      const { point, moved, changed } = gesture;
      gesture = undefined;
      let committed = changed;
      if (!point && !moved && event.type === 'pointerup') {
        const local = location(event)?.local;
        if (local && inPlot(local)) committed = addPoint(snapTemp(xToTemp(local.x)), yToDuty(local.y));
      }
      if (committed) notify();
    }

    svg.addEventListener('pointermove', move);
    svg.addEventListener('pointerup', event => { move(event); finish(event); });
    svg.addEventListener('pointercancel', finish);
    svg.addEventListener('lostpointercapture', finish);
    render();
    return root;
  }

  const api = Object.freeze({ create, workingTemperature });
  if (typeof window !== 'undefined') window.thermoCurveEditor = api;
  if (typeof module !== 'undefined' && module.exports) module.exports = api;
})();
