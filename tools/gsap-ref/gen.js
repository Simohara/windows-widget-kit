'use strict';

const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { gsap } = require('gsap');
const { dependencies } = require('./package.json');

assert.equal(gsap.version, dependencies.gsap, 'Install the pinned GSAP version before generating data.');
const families = [
  'linear', 'power0', 'power1', 'power2', 'power3', 'power4',
  'quad', 'cubic', 'quart', 'quint', 'strong',
  'sine', 'expo', 'circ', 'back', 'elastic', 'bounce'
];
const names = ['none', ...families.flatMap(name => [name, ...['in', 'out', 'inOut'].map(d => `${name}.${d}`)]),
  'back.out(1.4)', 'back.out(3)', 'elastic.out(1,0.3)', 'elastic.inOut(1.2,0.5)',
  'back.in(0)', 'back.out(0)', 'back.inOut(3)', 'back.out(-1)',
  'elastic.in(0.5,0.4)', 'elastic.out(0.5,0.4)', 'elastic.inOut(0.5,0.4)',
  'elastic.out(2)', 'elastic.inOut(2)', 'elastic.out(1,0)', 'elastic.inOut(1,0)',
  'back(2)', 'elastic(1.2,0.5)'];
assert.equal(new Set(names).size, names.length);
const eases = names.map(name => {
  const ease = gsap.parseEase(name);
  assert.equal(typeof ease, 'function', `GSAP did not resolve ${name}`);
  const values = Array.from({ length: 101 }, (_, i) => ease(i / 100));
  assert(values.every(Number.isFinite), `Nonfinite reference value for ${name}`);
  return { name, values };
});
const data = path.resolve(__dirname, '../../kit/tests/data');
fs.mkdirSync(data, { recursive: true });
fs.writeFileSync(path.join(data, 'gsap-eases.json'),
  JSON.stringify({ gsapVersion: gsap.version, step: 0.01, eases }, null, 2) + '\n');
// Paused real GSAP animations, sampled without a browser or a wall clock.
const times = [0, 0.025, 0.05, 0.1, 0.15, 0.19999, 0.2, 0.20001, 0.25, 0.3,
  0.35, 0.4, 0.45, 0.5, 0.6, 0.65, 0.8, 1, 1.2];
const cases = [];
function record(name, animation, target) {
  const values = times.map(t => {
    animation.totalTime(t, true);
    return target.x;
  });
  assert(values.every(Number.isFinite), `Nonfinite reference value for ${name}`);
  cases.push({ name, values });
  animation.kill();
}
function tween(name, from, to, vars, fromTo = false) {
  const target = { x: from };
  const options = { x: to, duration: 0.4, ease: 'power2.out', paused: true, ...vars };
  record(name, fromTo ? gsap.fromTo(target, { x: from }, options) : gsap.to(target, options), target);
}
tween('to', 0.2, 0.8);
tween('fromTo', -0.5, 1, { ease: 'back.out(3)' }, true);
// totalTime excludes an animation's own delay, so put the delay inside a timeline.
{
  const target = { x: 0.2 };
  record('delay', gsap.timeline({ paused: true }).to(target,
    { x: 0.8, duration: 0.4, delay: 0.2, ease: 'power2.out' }), target);
}
{
  const target = { x: 0.2 };
  record('keyframes', gsap.timeline({ paused: true })
    .to(target, { x: 0.6, duration: 0.2, ease: 'power2.out' })
    .to(target, { x: 0.1, duration: 0.15, delay: 0.1, ease: 'power1.in' })
    .set(target, { x: 0.8 }), target);
}
tween('repeat', 0.2, 0.8, { duration: 0.2, repeat: 2, ease: 'power1.out' });
tween('yoyo', 0.2, 0.8, { duration: 0.2, repeat: 3, yoyo: true, ease: 'power1.out' });
tween('infinite', 0.2, 0.8, { duration: 0.2, repeat: -1, yoyo: true, ease: 'power1.out' });
{
  const target = { x: 0.2 };
  record('zero', gsap.timeline({ paused: true }).set(target, { x: 0.8 }, 0.2), target);
}
for (let index = 0; index < 3; index++) {
  const targets = Array.from({ length: 3 }, () => ({ x: 0.1 }));
  record(`stagger${index}`, gsap.to(targets, {
    x: 0.9, duration: 0.3, ease: 'none', stagger: 0.1, paused: true
  }), targets[index]);
}
{
  const target = { x: 0.2 };
  const old = gsap.to(target, { x: 0.8, duration: 0.4, ease: 'power2.out', paused: true });
  old.totalTime(0.15, true);
  old.kill();
  record('overwrite', gsap.to(target,
    { x: -0.3, duration: 0.25, ease: 'power3.out', paused: true }), target);
}
fs.writeFileSync(path.join(data, 'gsap-tweens.json'),
  JSON.stringify({ gsapVersion: gsap.version, times, cases }, null, 2) + '\n');
gsap.ticker.sleep();
console.log(`GSAP ${gsap.version}: generated ${eases.length} eases, ${eases.length * 101} sample points.`);
console.log(`Generated ${cases.length} tween cases, ${cases.length * times.length} sample points.`);
