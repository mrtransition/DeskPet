/* DeskPet「桌面散步」P1：纯路径规划（无 Tauri / DOM 依赖）
 *
 * 窗口只做低频、小幅位置跟随：每 200ms 走约 3 CSS px（≤4px），行走动画由前端承担。
 * 边缘掉头采用「30px 安全边距 + 20px 触发线」两级策略：
 *   1) 规划阶段把目标点压在距工作区边缘至少 30px 处，正常散步不会撞墙；
 *   2) 执行阶段若真实位置进入 20px 触发线或被工作区夹住，则反向继续而不是硬停。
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

  function plan(info, cfg, rand) {
    const random = typeof rand === 'function' ? rand : Math.random;
    const src = info || {};
    const dpi = Math.max(0.25, num(src.dpi, 1));
    const minX = num(src.minX, 0);
    const maxX = Math.max(minX, num(src.maxX, minX));
    const x = Math.min(maxX, Math.max(minX, num(src.x, minX)));
    const cfgObj = cfg || {};
    // 性能预算集中在设置数据层；缺省仍沿用设计建议值（200ms / 3px）。
    const perf = cfgObj.performance || {};
    const tickMs = Math.round(clamp(num(perf.tickMs, TICK_MS), 200, 400));
    const wantStep = clamp(num(perf.stepPx, STEP_CSS), 2, 4);
    const distance = DISTANCE[cfgObj.distance] || DISTANCE.medium;
    const edge = EDGE_CSS * dpi;
    const margin = MARGIN_CSS * dpi;
    const room = (px, dir) => (dir > 0 ? maxX - px : px - minX);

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
      dpi, minX, maxX, edge, margin,
      dir, ticks, stepCss, distCss, budgetMs, tickMs,
    };
  }

  // 接近边缘或被工作区夹住时掉头。turnedUsed 保证一次散步最多掉头一次，
  // 避免在窄工作区里来回抖动。
  function turn(pos, dir, plan, clamped, turnedUsed) {
    if (turnedUsed) return { dir, turned: false };
    const p = plan || {};
    const edge = num(p.edge, EDGE_CSS);
    const minX = num(p.minX, 0);
    const maxX = num(p.maxX, minX + 1);
    const near = dir > 0 ? pos >= maxX - edge : pos <= minX + edge;
    if (!near && !clamped) return { dir, turned: false };
    return { dir: -dir, turned: true };
  }

  return { TICK_MS, STEP_CSS, EDGE_CSS, MARGIN_CSS, DISTANCE, plan, turn };
});
