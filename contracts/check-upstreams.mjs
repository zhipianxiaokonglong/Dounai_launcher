#!/usr/bin/env node
// 跨仓一致性检查：roles-v1.json 声明的端口、health 与契约探测路径，
// 必须与组装层、三个数据面上游以及 DexKit 辅助模块的源码一致。
//
// 用法：
//   node contracts/check-upstreams.mjs [--root <六仓共同上级目录>]
//   node contracts/check-upstreams.mjs --root ../upstreams   # CI
//
// 默认 root 是 contracts/ 的上两级，即本地工作区根目录。
// 缺少源码文件时直接失败，不把「检查不适用」当成通过。

import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));

function flag(name) {
  const i = process.argv.indexOf(name);
  return i > -1 && process.argv[i + 1] ? process.argv[i + 1] : null;
}

const root = path.resolve(flag('--root') || path.join(here, '..', '..'));
const rolesPath = path.resolve(flag('--roles') || path.join(here, 'roles-v1.json'));
if (!fs.existsSync(rolesPath)) {
  console.error(`缺少角色契约：${rolesPath}`);
  process.exit(1);
}
const doc = JSON.parse(fs.readFileSync(rolesPath, 'utf8'));
const byId = Object.fromEntries(doc.roles.map((r) => [r.id, r]));

const report = [];
let failed = 0;

function check(label, ok, detail) {
  report.push(`${ok ? '通过' : '失败'}  ${label}${detail ? `：${detail}` : ''}`);
  if (!ok) failed += 1;
}

function read(rel) {
  const p = path.join(root, rel);
  if (!fs.existsSync(p)) {
    console.error(`缺少文件：${p}`);
    console.error('源码缺失时检查不能跳过，请确认六个仓都已检出。');
    process.exit(1);
  }
  return fs.readFileSync(p, 'utf8');
}

// 从 FastAPI 源码拼出完整的 GET 路径。APIRouter 带 prefix，FastAPI 实例不带。
function getPaths(src) {
  const prefixes = new Map([['app', '']]);
  for (const m of src.matchAll(/(\w+)\s*=\s*APIRouter\([^)]*?prefix\s*=\s*"([^"]+)"/g)) {
    prefixes.set(m[1], m[2]);
  }
  for (const m of src.matchAll(/(\w+)\s*=\s*FastAPI\(/g)) {
    prefixes.set(m[1], '');
  }
  const out = [];
  for (const m of src.matchAll(/@(\w+)\.get\(\s*"([^"]+)"/g)) {
    const prefix = prefixes.get(m[1]);
    if (prefix !== undefined) out.push(prefix + m[2]);
  }
  return out;
}

const upstreams = {
  input: 'Dounai_input/src/dounai_input/api.py',
  llm: 'OmniNexus/src/omninexus/api/routes.py',
  output: 'MoodVoice/src/emotional_tts/api.py',
};

for (const [id, file] of Object.entries(upstreams)) {
  const role = byId[id];
  if (!role || !role.health || !role.required_contract) {
    check(`${id} 在 roles-v1.json 中有数据面声明`, false, '缺少 health 或 required_contract');
    continue;
  }
  const paths = getPaths(read(file));
  check(`${id} 的 health 路径与源码一致`, paths.includes(role.health.path), role.health.path);
  check(
    `${id} 的契约探测路径与源码一致`,
    paths.includes(role.required_contract.probe.path),
    role.required_contract.probe.path,
  );
  check(
    `${id} 的探测方法与源码一致`,
    role.required_contract.probe.method === 'GET',
    role.required_contract.probe.method,
  );
}

const dataPlane = doc.roles.filter((r) => r.kind === 'data_plane').map((r) => r.id).sort();
// Dounai 已把 core 拆到 packages/core；旧 tag 仍是 src/upstream。两种布局都兼容。
const adapterCandidates = [
  'Dounai/packages/core/src/upstream/adapters.ts',
  'Dounai/src/upstream/adapters.ts',
];
const adapterPath = adapterCandidates.find((rel) => fs.existsSync(path.join(root, rel)));
if (!adapterPath) {
  console.error('缺少 Dounai 的 upstream/adapters.ts（新旧布局都不存在）');
  process.exit(1);
}
const adapters = read(adapterPath);
const block = adapters.match(/DEFAULT_ENDPOINTS[^=]*=\s*\{([\s\S]*?)\}/);
check('组装层声明了 DEFAULT_ENDPOINTS', Boolean(block));
if (block) {
  const entries = [...block[1].matchAll(/(\w+)\s*:\s*"https?:\/\/[^"\s:]+:(\d+)"/g)]
    .map((m) => [m[1], Number(m[2])]);
  check(
    '组装层端点键与数据面角色一致',
    JSON.stringify(entries.map((e) => e[0]).sort()) === JSON.stringify(dataPlane),
    entries.map((e) => e[0]).join(', ') || '没有解析到端点',
  );
  for (const [role, port] of entries) {
    check(`${role} 的端口与 roles-v1.json 一致`, byId[role]?.port === port, String(port));
  }
}

// DexKit 是 auxiliary 旁路模块：不占规范端口，由启动器按备用端口段分配。
// 端点清单用 module_id 末段（dounai/dexkit 或 local/dexkit）识别它，并要求
// 启动命令带 {venv_python}、health 路径与 Dounai 客户端一致。
const dexkitManifest = JSON.parse(read('DexKit/manifest.json'));
const dexkitServer = read('DexKit/src/dexkit/server.py');
check(
  'DexKit manifest 是 tooling 旁路且不占规范端口',
  dexkitManifest.role === 'auxiliary'
    && dexkitManifest.auxiliary_kind === 'tooling'
    && Array.isArray(dexkitManifest.ports)
    && dexkitManifest.ports.length === 0,
  `${dexkitManifest.role}/${dexkitManifest.auxiliary_kind}`,
);
check(
  'DexKit manifest 的 module_id 可被端点清单识别',
  dexkitManifest.module_id.split('/').pop().toLowerCase() === 'dexkit',
  dexkitManifest.module_id,
);
check(
  'DexKit 启动命令由启动器注入 venv 并运行 dexkit 模块',
  /\{venv_python\}\s+-m\s+dexkit\b/.test(dexkitManifest.entry?.command ?? ''),
  dexkitManifest.entry?.command,
);
check(
  'DexKit 的 health 路径与 Dounai 客户端一致',
  dexkitServer.includes('"/v1/health"'),
  '/v1/health',
);

// 正则一个都没匹配到时差异为空，会假通过。断言检查项数量堵住这个口子。
const expectedChecks = Object.keys(upstreams).length * 3 + dataPlane.length + 2 + 4;
check('检查项齐全', report.length === expectedChecks);

console.log(report.join('\n'));
console.log('');
console.log(`合计 ${report.length} 项，失败 ${failed} 项。`);
process.exit(failed > 0 ? 1 : 0);
