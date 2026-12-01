/* DeskPet「桌面散步」P1/P2：纯路径规划（无 Tauri / DOM 依赖）
 *
 * 窗口只做低频、小幅位置跟随：每 200ms 走约 3 CSS px（≤4px），行走动画由前端承担。
 * 边缘掉头采用「30px 安全边距 + 20px 触发线」两级策略：
 *   1) 规划阶段把目标点压在距工作区边缘至少 30px 处，正常散步不会撞墙；
 *   2) 执行阶段若真实位置进入 20px 触发线或被工作区夹住，则反向继续而不是硬停。
 *
 * P2 增加三件与 DOM 无关的事，方便用 Node 直接回归：
 *   - easing：窗口跳变的前端亚像素补偿量（设计方案 2.3）；
 *   - bounds：按落点所在显示器实时刷新工作区边界（多显示器 / 混合 DPI）；
 *   - stepFor：把 CSS 步长按起步 DPI 归一化，跨到不同缩放的显示器时物理步长不突变。
 *
 * 坐标约定：info.x / minX / maxX 为物理像素；stepCss 为 CSS 像素，调用方直接传给
 * pet_walk_move（后端按 dpi 换算）。
 */
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.WalkPath = api;
})(typeof globalThis !== 'undefined' ? globalThis : this, function () {
  const TICK_MS = 200;        // 窗口位置更新间隔（设计建议 200–400ms）
  const STEP_CSS = 3;         // 每步 CSS 像素（设计建议 2–4px）
  const EDGE_CSS = 20;        // 掉头触发线：距边缘 <20px
  const MARGIN_CSS = 30;      // 目标点安全边距：预留 10px 缓冲，避免踩到触发线
  const DISTANCE = { short: 80, medium: 140, long: 200 };

  const num = (v, dft) => (typeof v === 'number' && Number.isFinite(v) ? v : dft);
  const clamp = (v, lo, hi) => Math.max(lo, Math.min(hi, v));
  const safeDpi = v => Math.max(0.25, num(v, 1));

  // 工作区边界统一按物理像素给出；edge / margin 随显示器缩放换算。
  // 散步过程中窗口可能被拖到另一台显示器，调用方每步用本函数刷新 plan。
  function bounds(minX, maxX, dpi) {
    const d = safeDpi(dpi);
    const lo = num(minX, 0);
    const hi = Math.max(lo, num(maxX, lo));
    return { minX: lo, maxX: hi, dpi: d, edge: EDGE_CSS * d, margin: MARGIN_CSS * d };
  }

  /* 前端缓动补偿：窗口在 tickMs 时右跳 dx，精灵先向反方向偏移 dx，
     再在同样时长里线性回到 0，把「跳」缝成「连续移动」（设计方案 2.3）。
     #stage 自带 scale(petSc)，精灵的 translateX 会被放大 petSc 倍，
     因此这里返回的是「未缩放的 CSS px」，需除以 scale 才能得到屏幕位移。 */
  function easing(dir, stepPx, tickMs, opts) {
    const o = opts || {};
    const on = o.enabled !== false;
    const scale = Math.max(0.25, num(o.scale, 1));
    const px = Math.abs(num(stepPx, STEP_CSS));
    const ms = Math.round(clamp(num(tickMs, TICK_MS), 200, 400));
    const d = dir < 0 ? -1 : 1;
    return {
      enabled: on && px > 0,
      offsetPx: on ? -d * px / scale : 0,
      durationMs: ms,
      scale,
    };
  }

  /* 后端把 CSS 步长乘以「当前窗口 dpi」换算成物理像素。多显示器缩放不同时，
     用起步 dpi 归一化后回传，保证物理步长恒定，不会跨屏后忽快忽慢。 */
  function stepFor(stepPx, planDpi, curDpi) {
    const base = safeDpi(planDpi);
    const cur = safeDpi(num(curDpi, base));
    return num(stepPx, STEP_CSS) * (base / cur);
  }

  function plan(info, cfg, rand) {
    const random = typeof rand === 'function' ? rand : Math.random;
    const src = info || {};
    const b = bounds(src.minX, src.maxX, src.dpi);
    const dpi = b.dpi;
    const x = clamp(num(src.x, b.minX), b.minX, b.maxX);
    const cfgObj = cfg || {};
    // 性能预算集中在设置数据层；缺省仍沿用设计建议值（200ms / 3px）。
    const perf = cfgObj.performance || {};
    const tickMs = Math.round(clamp(num(perf.tickMs, TICK_MS), 200, 400));
    const wantStep = clamp(num(perf.stepPx, STEP_CSS), 2, 4);
    const distance = DISTANCE[cfgObj.distance] || DISTANCE.medium;
    const edge = b.edge;
    const margin = b.margin;
    const room = (px, dir) => (dir > 0 ? b.maxX - px : px - b.minX);

    // 起步就贴边时直接换方向；两侧都没有安全余量则放弃本次散步
    let dir = random() < 0.5 ? -1 : 1;
    if (room(x, dir) <= margin) dir = -dir;
    const avail = room(x, dir);
    if (avail <= margin) return null;

    const wantCss = distance * (0.9 + random() * 0.2);
    const distCss = Math.max(1, Math.min(wantCss, (avail - margin) / dpi));
    const budgetMs = Math.min(15000, Math.max(8000, (distCss / 15) * 1000));
    // 先按 3px/步估算，再压到预算能容纳的步数内；向上取整的误差由步长吸收
    const maxTicks = Math.max(8, Math.floor(budgetMs / tickMs));
    const ticks = Math.max(8, Math.min(Math.ceil(distCss / wantStep), maxTicks));
    const stepCss = distCss / ticks;

    return {
      dpi, minX: b.minX, maxX: b.maxX, edge, margin,
      dir, ticks, stepCss, distCss, budgetMs, tickMs,
    };
  }

  // 接近边缘或被工作区夹住时掉头。turnedUsed 保证一次散步最多掉头一次，
  // 避免在窄工作区里来回抖动。plan 可由 bounds() 每步刷新后传入。
  function turn(pos, dir, plan, clamped, turnedUsed) {
    if (turnedUsed) return { dir, turned: false };
    const p = plan || {};
    const edge = num(p.edge, EDGE_CSS);
    const minX = num(p.minX, 0);
    const maxX = Math.max(minX, num(p.maxX, minX + 1));
    const near = dir > 0 ? pos >= maxX - edge : pos <= minX + edge;
    if (!near && !clamped) return { dir, turned: false };
    return { dir: -dir, turned: true };
  }

  return {
    TICK_MS, STEP_CSS, EDGE_CSS, MARGIN_CSS, DISTANCE,
    bounds, easing, stepFor, plan, turn,
  };
});
