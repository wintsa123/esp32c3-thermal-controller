/* Rev I 产品示意：位置参考元件面，不表示针序、线路或实际尺寸。 */
(() => {
  'use strict';

  const PORTS = {
    ntc:   { x: -4.25, z: -2.65, count: 3, pitch: 0.51, label: 'J4' },
    pump:  { x:  5.65, z: -0.50, count: 4, pitch: 0.59, label: 'J2', vertical: true },
    fan_a: { x: -0.36, z:  2.88, count: 4, pitch: 0.59, label: 'J3' },
    fan_b: { x:  3.61, z:  2.88, count: 4, pitch: 0.59, label: 'J6' }
  };
  const UART = { x: 4.30, z: -2.82, count: 4, pitch: 0.46, label: 'J5' };
  const INPUT = [[-5.63, -0.72], [-5.63, 0.91]];
  const MOUNTS = [[-5.94, -3.18], [5.95, -3.22], [-5.95, 3.14], [6.00, 3.18]];
  const OUTLINE = [
    [-6.60, -3.43], [-6.18, -3.85], [-1.34, -3.85], [-1.08, -3.12],
    [1.49, -3.12], [1.75, -3.85], [6.18, -3.85], [6.60, -3.43],
    [6.60, 3.40], [6.15, 3.85], [-6.15, 3.85], [-6.60, 3.40]
  ];
  const FRAME_WIDTH = 17.5;
  const FRAME_HEIGHT = FRAME_WIDTH * 2 / 3;
  const ANCHOR_Y = 0.42;
  // 右侧水泵与风扇 B 在顺向转动时会靠近，窄屏保留 44px 点击区。
  const MIN_YAW = -Math.PI / 15;
  const MAX_YAW = Math.PI / 36;
  const REQUIRED = [
    'WebGLRenderer', 'Scene', 'Group', 'OrthographicCamera', 'Vector3', 'Object3D',
    'InstancedMesh', 'Mesh', 'BoxGeometry', 'CylinderGeometry', 'PlaneGeometry',
    'Shape', 'Path', 'ExtrudeGeometry', 'MeshStandardMaterial', 'MeshBasicMaterial',
    'CanvasTexture', 'HemisphereLight', 'DirectionalLight'
  ];

  function contacts({ x, z, count, pitch, vertical }) {
    return Array.from({ length: count }, (_, i) => {
      const offset = (i - (count - 1) / 2) * pitch;
      return vertical ? [x, z + offset] : [x + offset, z];
    });
  }

  function makeBoard(T, board) {
    const standard = (color, metalness = 0.12, roughness = 0.57) => (
      new T.MeshStandardMaterial({ color, metalness, roughness })
    );
    const mat = {
      top: standard(0x124c40), edge: standard(0x113029), seam: standard(0x5d7963),
      trace: standard(0x267866), traceDim: standard(0x1e6252),
      pad: standard(0x153d36), gold: standard(0xeabf68, 0.47, 0.34),
      paleGold: standard(0xffda8a, 0.40, 0.31), bronze: standard(0x9f6536, 0.44, 0.40),
      dark: standard(0x171f25), black: standard(0x0d1619),
      graphite: standard(0x333e42, 0.18), lightMetal: standard(0xb8cbd1, 0.34, 0.35),
      rim: standard(0x788f99, 0.45, 0.33), ceramic: standard(0xb6906a),
      plum: standard(0x8b6154), glass: standard(0x82d0ac, 0.05, 0.30)
    };
    const boxGeo = new T.BoxGeometry(1, 1, 1);
    const cylGeo = new T.CylinderGeometry(1, 1, 1, 28);
    const solid = new T.Object3D();
    const batches = new Map();

    // 用实例批次合并重复元件；拖动时只更新整块 PCB 的变换。
    function instance(geo, material, x, y, z, sx, sy, sz, yaw = 0, pitch = 0) {
      if (!batches.has(geo)) batches.set(geo, new Map());
      const byMaterial = batches.get(geo);
      if (!byMaterial.has(material)) byMaterial.set(material, []);
      solid.position.set(x, y, z);
      solid.rotation.set(pitch, yaw, 0);
      solid.scale.set(sx, sy, sz);
      solid.updateMatrix();
      byMaterial.get(material).push(solid.matrix.clone());
    }
    const box = (m, x, y, z, w, h, d, tilt) => instance(boxGeo, m, x, y, z, w, h, d, tilt);
    const cyl = (m, x, y, z, r, h) => instance(cylGeo, m, x, y, z, r, h, r);

    function bar(m, a, b, y, width, depth = 0.012) {
      const dx = b[0] - a[0], dz = b[1] - a[1];
      box(m, a[0] + dx / 2, y, a[1] + dz / 2,
        Math.hypot(dx, dz) + width * 0.6, depth, width, -Math.atan2(dz, dx));
    }

    function circleHole(shape, x, z, r) {
      const path = new T.Path();
      path.absarc(x, z, r, 0, Math.PI * 2, true);
      shape.holes.push(path);
    }

    function ringGeometry(outer, inner, thickness) {
      const shape = new T.Shape();
      shape.absarc(0, 0, outer, 0, Math.PI * 2, false);
      circleHole(shape, 0, 0, inner);
      return new T.ExtrudeGeometry(shape, { depth: thickness, bevelEnabled: false, curveSegments: 12 });
    }

    const socketRing = ringGeometry(0.186, 0.097, 0.048);
    const inputRing = ringGeometry(0.405, 0.207, 0.088);
    const mountRing = ringGeometry(0.364, 0.228, 0.044);
    const viaRing = ringGeometry(0.067, 0.027, 0.023);
    const socketWall = ringGeometry(0.122, 0.090, 0.36);
    const inputWall = ringGeometry(0.247, 0.195, 0.36);
    const mountWall = ringGeometry(0.258, 0.217, 0.36);
    const ring = (geometry, material, x, y, z) => (
      instance(geometry, material, x, y, z, 1, 1, 1, 0, Math.PI / 2)
    );

    const outline = new T.Shape();
    outline.moveTo(...OUTLINE[0]);
    for (const point of OUTLINE.slice(1)) outline.lineTo(...point);
    outline.closePath();
    for (const port of [...Object.values(PORTS), UART]) {
      for (const [x, z] of contacts(port)) circleHole(outline, x, z, 0.116);
    }
    for (const [x, z] of INPUT) circleHole(outline, x, z, 0.237);
    for (const [x, z] of MOUNTS) circleHole(outline, x, z, 0.250);
    const laminate = new T.Mesh(
      new T.ExtrudeGeometry(outline, { depth: 0.35, bevelEnabled: false, curveSegments: 10 }),
      [mat.top, mat.edge]
    );
    laminate.rotation.x = Math.PI / 2;
    board.add(laminate);

    const nearEdge = [[-6.62, 3.4], [-6.16, 3.866], [6.16, 3.866], [6.616, 3.41], [6.616, -3.43]];
    for (let i = 1; i < nearEdge.length; i++) bar(mat.seam, nearEdge[i - 1], nearEdge[i], -0.244, 0.021, 0.025);

    for (const [x, z] of MOUNTS) {
      ring(mountWall, mat.edge, x, 0.008, z);
      ring(mountRing, mat.rim, x, 0.047, z);
    }
    for (const [x, z] of INPUT) {
      ring(inputWall, mat.bronze, x, 0.023, z);
      ring(inputRing, mat.paleGold, x, 0.095, z);
    }
    for (const port of [...Object.values(PORTS), UART]) {
      for (const [x, z] of contacts(port)) {
        ring(socketWall, mat.bronze, x, 0.013, z);
        ring(socketRing, port === UART ? mat.rim : mat.gold, x, 0.055, z);
      }
    }

    // 表面走线与丝印均为装饰，不和端子建立连接关系。
    const traceSets = [
      { x: -5.03, z: -1.89, dx: 0.18, dz: 0.15, n: 4, points: [[0, 0], [0.57, 0], [1.08, 0.51], [2.48, 0.51]] },
      { x: -5.06, z: 1.62, dx: 0.17, dz: 0.17, n: 4, points: [[0, 0], [0.54, 0], [1.05, -0.51], [2.35, -0.51]] },
      { x: 1.48, z: -2.79, dx: 0.17, dz: 0.15, n: 4, points: [[0, 0], [0.38, 0], [0.88, 0.50], [1.70, 0.50]] },
      { x: 0.54, z: 0.61, dx: 0.17, dz: 0.13, n: 5, points: [[0, 0], [0.91, 0], [1.44, 0.53], [2.85, 0.53]] },
      { x: 1.01, z: -0.12, dx: 0.17, dz: 0.14, n: 3, points: [[0, 0], [0.55, -0.55], [2.10, -0.55], [2.60, -0.05], [3.72, -0.05]] },
      { x: -4.84, z: 2.65, dx: 0.17, dz: 0.15, n: 3, points: [[0, 0], [1.00, 0], [1.58, -0.58], [2.35, -0.58]] }
    ];
    for (const set of traceSets) {
      for (let i = 0; i < set.n; i++) {
        const pts = set.points.map(([x, z]) => [x + set.x + i * set.dx, z + set.z + i * set.dz]);
        for (let j = 1; j < pts.length; j++) bar(i % 2 ? mat.traceDim : mat.trace, pts[j - 1], pts[j], 0.008, 0.040);
        for (const [x, z] of [pts[0], pts[pts.length - 1]]) ring(viaRing, mat.bronze, x, 0.036, z);
      }
    }
    for (const [x, z] of [[-4.92, 2.12], [-4.72, 2.12], [-4.52, 2.12], [4.80, 2.06], [5.02, 2.06], [5.24, 2.06], [3.16, -1.02], [3.38, -1.02], [3.60, -1.02]]) {
      ring(viaRing, mat.gold, x, 0.036, z);
    }

    // 无线模组：天线区域朝板边缺口，镀金侧边与拉丝金属盖分层建模。
    box(mat.black, 0.20, 0.102, -2.16, 2.63, 0.20, 2.72);
    box(mat.graphite, 0.20, 0.219, -2.03, 2.56, 0.06, 2.42);
    box(mat.rim, 0.20, 0.344, -1.77, 2.19, 0.24, 1.57);
    box(mat.lightMetal, 0.20, 0.471, -1.79, 2.03, 0.034, 1.43);
    box(mat.black, 0.20, 0.222, -3.06, 2.39, 0.068, 0.70);
    const antenna = [[-0.76, -3.19], [-0.57, -3.19], [-0.57, -2.91], [-0.30, -2.91], [-0.30, -3.28], [0.00, -3.28], [0.00, -2.91], [0.30, -2.91], [0.30, -3.28], [0.60, -3.28], [0.60, -2.91], [0.96, -2.91]];
    for (let i = 1; i < antenna.length; i++) bar(mat.bronze, antenna[i - 1], antenna[i], 0.266, 0.037);
    for (const sign of [-1, 1]) {
      for (let i = 0; i < 7; i++) {
        box(mat.gold, 0.20 + sign * 1.297, 0.148, -2.62 + i * 0.272, 0.24, 0.057, 0.113);
      }
    }

    function capacitor(x, z, r, h) {
      cyl(mat.gold, x, 0.018, z, r + 0.066, 0.034);
      cyl(mat.black, x, 0.10, z, r * 1.045, 0.18);
      cyl(mat.rim, x, h * 0.5 + 0.12, z, r, h);
      cyl(mat.lightMetal, x, h + 0.13, z, r * 0.93, 0.041);
      const y = h + 0.153;
      bar(mat.graphite, [x - r * 0.53, z], [x + r * 0.53, z], y, 0.026, 0.006);
      bar(mat.graphite, [x, z - r * 0.51], [x, z + r * 0.51], y, 0.026, 0.006);
    }
    capacitor(-4.23, -0.84, 0.55, 0.82);
    capacitor(-4.15, 0.64, 0.44, 0.65);
    capacitor(4.34, -1.00, 0.39, 0.52);

    function chip(x, z, w, d, pins, metalTab = false) {
      box(mat.pad, x, 0.024, z, w + 0.50, 0.04, d + 0.10);
      for (const sign of [-1, 1]) {
        for (let i = 0; i < pins; i++) {
          box(mat.rim, x + sign * (w / 2 + 0.08), 0.093,
            z + ((i + 0.5) / pins - 0.5) * d, 0.36, 0.105, (d / pins) * 0.56);
        }
      }
      box(mat.dark, x, 0.185, z, w, 0.25, d);
      box(mat.graphite, x, 0.32, z, w * 0.93, 0.029, d * 0.91);
      cyl(mat.rim, x - w * 0.29, 0.34, z - d * 0.29, 0.047, 0.017);
      if (metalTab) box(mat.dark, x, 0.341, z - d * 0.16, w * 0.72, 0.023, 0.12);
    }
    chip(-2.36, -1.35, 0.84, 0.87, 4);
    chip(-0.99, 1.44, 1.22, 0.83, 5, true);
    chip(2.29, 1.45, 1.22, 0.83, 5, true);
    chip(4.29, 0.84, 0.73, 0.69, 4);
    chip(2.56, -1.45, 0.60, 0.65, 3);

    box(mat.rim, -2.46, 0.078, 0.35, 1.51, 0.135, 1.25);
    box(mat.dark, -2.46, 0.39, 0.35, 1.29, 0.59, 1.12);
    box(mat.graphite, -2.46, 0.69, 0.35, 1.16, 0.038, 1.00);
    cyl(mat.gold, -4.11, 0.033, 2.03, 0.41, 0.055);
    cyl(mat.black, -4.11, 0.30, 2.03, 0.36, 0.49);
    cyl(mat.graphite, -4.11, 0.55, 2.03, 0.34, 0.035);
    cyl(mat.black, -4.11, 0.572, 2.03, 0.087, 0.02);

    function passive(x, z, tilt, color, scale = 1) {
      const w = 0.32 * scale, d = 0.16 * scale;
      box(mat.gold, x, 0.047, z, w + 0.13, 0.078, d + 0.02, tilt);
      box(mat.rim, x, 0.095, z, w + 0.055, 0.096, d, tilt);
      box(color, x, 0.106, z, w * 0.67, 0.102, d + 0.017, tilt);
    }
    for (const [x, z, count, spacing, tilt, alongZ] of [
      [-3.65, -1.78, 4, 0.35, Math.PI / 2, false], [-2.82, -0.62, 3, 0.25, 0, true],
      [-1.46, -0.49, 5, 0.34, Math.PI / 2, false], [1.63, -0.94, 4, 0.24, 0, true],
      [2.91, -0.43, 3, 0.35, Math.PI / 2, false], [3.33, 0.34, 3, 0.26, 0, true],
      [0.26, 1.28, 3, 0.22, 0, true], [-2.80, 1.72, 3, 0.34, Math.PI / 2, false],
      [4.81, 1.70, 3, 0.31, Math.PI / 2, false], [2.77, -2.60, 3, 0.32, Math.PI / 2, false]
    ]) {
      for (let i = 0; i < count; i++) {
        passive(x + (alongZ ? 0 : i * spacing), z + (alongZ ? i * spacing : 0), tilt,
          [mat.ceramic, mat.dark, mat.plum][i % 3]);
      }
    }
    passive(2.73, 0.34, 0, mat.glass, 1.19);

    for (const [geo, byMaterial] of batches) {
      for (const [material, matrices] of byMaterial) {
        const batch = new T.InstancedMesh(geo, material, matrices.length);
        matrices.forEach((matrix, i) => batch.setMatrixAt(i, matrix));
        batch.instanceMatrix.needsUpdate = true;
        board.add(batch);
      }
    }
    addDecals(T, board);
  }

  function paintPlane(T, parent, { width, depth, x = 0, y, z = 0, pixels = 112 }, paint) {
    const canvas = document.createElement('canvas');
    canvas.width = Math.ceil(width * pixels);
    canvas.height = Math.ceil(depth * pixels);
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(canvas.width / width, 0, 0, canvas.height / depth, canvas.width / 2, canvas.height / 2);
    paint(ctx);
    const map = new T.CanvasTexture(canvas);
    if (T.SRGBColorSpace) map.colorSpace = T.SRGBColorSpace;
    const mesh = new T.Mesh(new T.PlaneGeometry(width, depth), new T.MeshBasicMaterial({
      map, transparent: true, depthWrite: false, toneMapped: false
    }));
    mesh.rotation.x = -Math.PI / 2;
    mesh.position.set(x, y, z);
    parent.add(mesh);
  }

  function addDecals(T, board) {
    paintPlane(T, board, { width: 13.25, depth: 7.75, y: 0.026 }, (ctx) => {
      const rect = (x, z, w, d) => ctx.strokeRect(x - w / 2, z - d / 2, w, d);
      const text = (value, x, z, size = 0.235, color = '#a4c8aa') => {
        ctx.fillStyle = color;
        ctx.font = `600 ${size}px monospace`;
        ctx.fillText(value, x, z);
      };
      ctx.lineWidth = 0.022;
      ctx.strokeStyle = 'rgba(162, 217, 188, 0.48)';
      ctx.beginPath();
      ctx.moveTo(-6.31, -2.73); ctx.lineTo(-6.31, 2.50);
      ctx.moveTo(-5.30, 3.54); ctx.lineTo(5.29, 3.54);
      ctx.moveTo(6.26, 2.44); ctx.lineTo(6.26, -2.42);
      ctx.moveTo(-5.25, -3.50); ctx.lineTo(-1.59, -3.50);
      ctx.moveTo(1.79, -3.50); ctx.lineTo(5.43, -3.50);
      ctx.stroke();
      for (const port of [...Object.values(PORTS), UART]) {
        const length = port.pitch * (port.count - 1) + 0.65;
        const w = port.vertical ? 0.64 : length;
        const d = port.vertical ? length : 0.68;
        rect(port.x, port.z, w, d);
        text(port.label, port.x - w / 2, port.z - d / 2 - 0.105);
      }
      rect(-5.63, 0.095, 1.07, 2.63);
      text('J1', -6.16, -1.34);
      text('THERMO / CONTROL', -4.99, 3.28, 0.29, '#c0e1c7');
      text('REV I', 0.69, 3.33, 0.24, '#dbbf81');
      text('U2', -1.42, -2.80);
      text('BZ1', -4.57, 1.49, 0.20);
      text('U4', -2.92, -1.99, 0.20);
      text('Q1', -1.81, 2.03, 0.20);
      text('Q2', 1.46, 2.03, 0.20);
    });
    paintPlane(T, board, { width: 1.94, depth: 1.28, x: 0.20, y: 0.491, z: -1.79 }, (ctx) => {
      ctx.fillStyle = '#41585d';
      ctx.font = '700 0.235px monospace';
      ctx.fillText('ESP-C3', -0.68, -0.03);
      ctx.font = '600 0.16px monospace';
      ctx.fillText('RF MODULE', -0.68, 0.235);
      ctx.fillRect(-0.66, 0.40, 1.22, 0.028);
      ctx.fillRect(-0.66, 0.475, 0.81, 0.028);
    });
    paintPlane(T, board, { width: 0.94, depth: 0.66, x: -2.46, y: 0.712, z: 0.35 }, (ctx) => {
      ctx.fillStyle = '#b9c4c1';
      ctx.font = '700 0.24px monospace';
      ctx.fillText('4R7', -0.22, 0.08);
    });
  }

  function init() {
    const stage = document.getElementById('pcb-stage');
    if (!stage) return;
    const canvas = stage.querySelector('#pcb-canvas');
    const reset = stage.querySelector('#pcb-reset') || document.getElementById('pcb-reset');
    const buttons = Array.from(stage.querySelectorAll('button[data-pcb-port]'))
      .filter((button) => Object.prototype.hasOwnProperty.call(PORTS, button.dataset.pcbPort));
    const T = window.ThermoThree;
    let renderer, scene, camera, board, vector, observer;
    let width = 0, height = 0, pixelRatio = 0, frame = 0, yaw = 0;
    let drag = null, lost = false, stopped = false;

    function fallback() {
      stage.dataset.renderer = 'fallback';
      for (const button of buttons) {
        button.style.removeProperty('left');
        button.style.removeProperty('top');
      }
    }
    fallback();
    if (!canvas || !T || REQUIRED.some((key) => typeof T[key] !== 'function')) return;

    function stop() {
      stopped = true;
      fallback();
      endDrag();
      if (observer) observer.disconnect();
      window.removeEventListener('resize', schedule);
      if (renderer) renderer.dispose();
    }

    function render() {
      frame = 0;
      if (stopped || lost) return;
      const w = stage.clientWidth, h = stage.clientHeight;
      if (w < 1 || h < 1) return;
      const dpr = Math.min(window.devicePixelRatio || 1, 1.5);
      try {
        if (w !== width || h !== height || dpr !== pixelRatio) {
          if (dpr !== pixelRatio) renderer.setPixelRatio(dpr);
          renderer.setSize(w, h, false);
          const aspect = w / h;
          const viewHeight = Math.max(FRAME_HEIGHT, FRAME_WIDTH / aspect);
          camera.left = -viewHeight * aspect / 2;
          camera.right = -camera.left;
          camera.top = viewHeight / 2;
          camera.bottom = -camera.top;
          camera.updateProjectionMatrix();
          camera.updateMatrixWorld();
          width = w;
          height = h;
          pixelRatio = dpr;
        }
        board.rotation.y = yaw;
        renderer.render(scene, camera);
        if (renderer.getContext().isContextLost()) {
          fallback();
          return;
        }
        for (const button of buttons) {
          const { x, z } = PORTS[button.dataset.pcbPort];
          vector.set(x, ANCHOR_Y, z);
          board.localToWorld(vector).project(camera);
          button.style.left = `${((1 + vector.x) * 50).toFixed(3)}%`;
          button.style.top = `${((1 - vector.y) * 50).toFixed(3)}%`;
        }
        stage.dataset.renderer = 'webgl';
      } catch (_) {
        stop();
      }
    }

    function schedule() {
      if (!frame && !stopped && !lost) frame = window.requestAnimationFrame(render);
    }

    function endDrag(event) {
      if (!drag || (event && event.pointerId !== drag.id)) return;
      const { id } = drag;
      drag = null;
      if (canvas.hasPointerCapture(id)) canvas.releasePointerCapture(id);
    }

    try {
      const context = canvas.getContext('webgl2', { alpha: true, antialias: true });
      if (!context) return;
      renderer = new T.WebGLRenderer({ canvas, context, alpha: true, antialias: true });
      renderer.setClearColor(0x000000, 0);
      scene = new T.Scene();
      camera = new T.OrthographicCamera(-1, 1, 1, -1, 0.1, 80);
      camera.position.set(6, 15.20, 18);
      camera.lookAt(0, 0.20, 0);
      vector = new T.Vector3();
      board = new T.Group();
      scene.add(board);
      const key = new T.DirectionalLight(0xffeddb, 2.1);
      key.position.set(-5, 10, 7);
      const fill = new T.DirectionalLight(0xa7dbff, 1.0);
      fill.position.set(4, 5, -7);
      scene.add(new T.HemisphereLight(0xe5fbec, 0x294940, 1.55), key, fill);

      paintPlane(T, board, { width: 16.6, depth: 11.6, y: -0.65, z: 0.32, pixels: 48 }, (ctx) => {
        ctx.save();
        ctx.scale(7.65, 5.40);
        const gradient = ctx.createRadialGradient(0, 0, 0.40, 0, 0, 1);
        gradient.addColorStop(0, 'rgba(2, 12, 12, 0.48)');
        gradient.addColorStop(0.61, 'rgba(2, 12, 12, 0.37)');
        gradient.addColorStop(1, 'rgba(2, 12, 12, 0)');
        ctx.fillStyle = gradient;
        ctx.fillRect(-1, -1, 2, 2);
        ctx.restore();
      });
      makeBoard(T, board);

      canvas.style.touchAction = 'pan-y pinch-zoom';
      canvas.addEventListener('webglcontextlost', (event) => {
        if (stopped) return;
        event.preventDefault();
        lost = true;
        if (frame) window.cancelAnimationFrame(frame);
        frame = 0;
        endDrag();
        fallback();
      });
      canvas.addEventListener('webglcontextrestored', () => {
        if (stopped) return;
        lost = false;
        width = height = pixelRatio = 0;
        schedule();
      });
      // 手势只从画布开始；热点按钮保留原生点击、焦点及键盘交互。
      canvas.addEventListener('pointerdown', (event) => {
        if (stage.dataset.renderer !== 'webgl' || drag || !event.isPrimary || event.button !== 0) return;
        drag = { id: event.pointerId, x: event.clientX, y: event.clientY, yaw, active: false };
        canvas.setPointerCapture(event.pointerId);
      });
      canvas.addEventListener('pointermove', (event) => {
        if (!drag || event.pointerId !== drag.id) return;
        const dx = event.clientX - drag.x;
        const dy = event.clientY - drag.y;
        if (!drag.active) {
          if (Math.max(Math.abs(dx), Math.abs(dy)) < 6) return;
          if (Math.abs(dy) > Math.abs(dx)) {
            endDrag(event);
            return;
          }
          drag.active = true;
        }
        const next = Math.max(MIN_YAW, Math.min(MAX_YAW, drag.yaw - dx / Math.max(width, 260) * 1.32));
        if (next === yaw) return;
        yaw = next;
        schedule();
      });
      for (const event of ['pointerup', 'pointercancel', 'lostpointercapture']) {
        canvas.addEventListener(event, endDrag);
      }
      if (reset) reset.addEventListener('click', () => {
        endDrag();
        if (yaw === 0) return;
        yaw = 0;
        schedule();
      });
      if (typeof ResizeObserver === 'function') {
        observer = new ResizeObserver(schedule);
        observer.observe(stage);
      }
      window.addEventListener('resize', schedule);
      schedule();
    } catch (_) {
      stop();
    }
  }

  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', init, { once: true });
  else init();
})();
