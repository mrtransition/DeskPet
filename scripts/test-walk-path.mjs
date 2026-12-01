// 桌面散步 P1 路径规划回归：无浏览器 / 无 Tauri 依赖，直接加载 src/walk-path.js
import assert from 'node:assert/strict';
import WalkPath from '../src/walk-path.js';

const fixed = seq => {
  let i = 0;
  return () => seq[i++ % seq.length];
};

// 1) 三档距离：步长 2–4px / 200ms，整体时长落在 8–15s
for (const [distance, base] of Object.entries(WalkPath.DISTANCE)) {
  const p = WalkPath.plan({ x: 800, minX: 0, maxX: 1920, dpi: 1 }, { distance }, fixed([0.8, 0.5]));
  assert.ok(p, distance + ' 应有可行路径');
  assert.ok(p.stepCss >= 2 && p.stepCss <= 4, distance + ' 步长应在 2–4px');
  assert.equal(p.tickMs, 200);
  assert.ok(p.ticks * p.tickMs <= p.budgetMs, distance + ' 单程不应超预算');
  assert.ok(p.budgetMs + 1600 <= 15000, distance + ' 含停顿总时长不应超过 15s');
  assert.ok(p.distCss >= base * 0.9 && p.distCss <= base * 1.1, distance + ' 距离应贴近配置值');
}

// 2) 起步贴边：直接反向，不朝墙走
const edge = WalkPath.plan({ x: 1910, minX: 0, maxX: 1920, dpi: 1 }, { distance: 'medium' }, fixed([0.8, 0.5]));
assert.equal(edge.dir, -1);
assert.ok(edge.distCss <= 1880);

// 3) 两侧都不足安全边距：放弃本次散步
assert.equal(WalkPath.plan({ x: 25, minX: 0, maxX: 50, dpi: 1 }, {}, fixed([0.8, 0.5])), null);

// 4) 执行期掉头：进入 20px 触发线或被夹住时反向；一次散步最多掉头一次
const p = WalkPath.plan({ x: 500, minX: 0, maxX: 1920, dpi: 1 }, {}, fixed([0.8, 0.5]));
assert.deepEqual(WalkPath.turn(1915, 1, p, false, false), { dir: -1, turned: true });
assert.deepEqual(WalkPath.turn(15, -1, p, false, false), { dir: 1, turned: true });
assert.deepEqual(WalkPath.turn(700, 1, p, true, false), { dir: -1, turned: true });
assert.deepEqual(WalkPath.turn(1915, 1, p, false, true), { dir: 1, turned: false });
assert.deepEqual(WalkPath.turn(700, 1, p, false, false), { dir: 1, turned: false });

// 5) 高 DPI 下边距按物理像素换算，步长仍按 CSS 像素计算
const hidpi = WalkPath.plan({ x: 500, minX: 0, maxX: 3840, dpi: 2 }, { distance: 'long' }, fixed([0.8, 0.5]));
assert.equal(hidpi.margin, 60);
assert.equal(hidpi.edge, 40);
assert.ok(hidpi.stepCss <= 4);

// 6) P2 缓动补偿：窗口右跳时精灵先左偏，缩放后仍与屏幕位移一致
assert.deepEqual(WalkPath.easing(1, 3, 200), { enabled: true, offsetPx: -3, durationMs: 200, scale: 1 });
assert.equal(WalkPath.easing(-1, 3, 200).offsetPx, 3);
assert.equal(WalkPath.easing(1, 3, 200, { scale: 1.5 }).offsetPx, -2);
assert.deepEqual(WalkPath.easing(1, 3, 200, { enabled: false }), {
  enabled: false, offsetPx: 0, durationMs: 200, scale: 1,
});
assert.equal(WalkPath.easing(1, 3, 100).durationMs, 200);
assert.equal(WalkPath.easing(1, 3, 900).durationMs, 400);
assert.equal(WalkPath.easing(1, 0, 200).enabled, false);

// 7) P2 多显示器：边界与 dpi 换算
assert.deepEqual(WalkPath.bounds(0, 1920, 1), { minX: 0, maxX: 1920, dpi: 1, edge: 20, margin: 30 });
assert.equal(WalkPath.bounds(-1920, 0, 2).margin, 60);
assert.equal(WalkPath.bounds(0, 3840, 2).edge, 40);
assert.equal(WalkPath.bounds(500, 100, 1).maxX, 500, 'maxX 小于 minX 时应收敛到 minX');
// 混合 DPI：后端乘当前 dpi 后应还原为起步时的物理步长
assert.equal(WalkPath.stepFor(3, 1, 2), 1.5);
assert.equal(WalkPath.stepFor(3, 2, 1), 6);
assert.equal(WalkPath.stepFor(3, 1, undefined), 3);
assert.equal(WalkPath.stepFor(3, 1, 2) * 2, 3);
assert.equal(WalkPath.stepFor(3, 2, 1) * 1, 6);

// 8) P2 实时边界：宠物换到另一台显示器后按新工作区判断掉头，不沿用旧边界
const moved = WalkPath.bounds(1920, 3840, 1.5);
assert.equal(moved.edge, 30);
assert.equal(moved.margin, 45);
const live = WalkPath.plan({ x: 2000, minX: 1920, maxX: 3840, dpi: 1.5 }, {}, fixed([0.8, 0.5]));
Object.assign(live, moved);
assert.deepEqual(WalkPath.turn(3830, 1, live, false, false), { dir: -1, turned: true });
assert.deepEqual(WalkPath.turn(2500, 1, live, false, false), { dir: 1, turned: false });

console.log('桌面散步路径规划（P1 + P2）：全部用例通过');
