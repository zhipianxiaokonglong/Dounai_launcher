/**
 * 容器引擎的用户可见契约。
 *
 * 引擎切换是「改标记，不自动准备环境」：切完要用户自己点构建镜像或装依赖。
 * 这里钉住这条交互，以及菜单在 Docker 不可用时禁用的门槛——回归时这几处
 * 最容易悄悄退化成「切了引擎却直接启动」，然后报一堆看不懂的错误。
 */

import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

const modules = readFileSync(resolve(process.cwd(), "src/ui/views/modules.ts"), "utf8");
const bridge = readFileSync(resolve(process.cwd(), "src/bridge.ts"), "utf8");
const css = readFileSync(resolve(process.cwd(), "styles/app.css"), "utf8");

describe("engine UI contract", () => {
  it("marks docker instances with a distinct chip", () => {
    expect(modules).toMatch(/view\.engine === "docker"[\s\S]{0,120}chip chip--docker/);
    expect(css).toMatch(/\.chip--docker\s*\{[^}]*background: var\(--panel-2\)/);
  });

  it("calls prepare a container image build instead of dependency install", () => {
    expect(modules).toMatch(/const label = docker \? "构建镜像" : "安装依赖"/);
    // 容器模式没有离线 venv，离线安装这一项必须只对 native 出现。
    const menu = modules.match(/function instanceMenuHtml\([\s\S]*?\n\}/)?.[0] ?? "";
    expect(menu).toContain('if (view.engine === "docker")');
    expect(menu).toContain('data-act="prepare-offline"');
  });

  it("only offers an engine switch when the manifest supports it", () => {
    const menu = modules.match(/function instanceMenuHtml\([\s\S]*?\n\}/)?.[0] ?? "";
    expect(menu).toMatch(/if \(view\.container_supported\)/);
    expect(menu).toContain('data-act="switch-engine"');
  });

  it("disables switching to docker when no engine is available", () => {
    const menu = modules.match(/function instanceMenuHtml\([\s\S]*?\n\}/)?.[0] ?? "";
    expect(menu).toMatch(/target === "docker" && !view\.docker_available/);
    expect(menu).toMatch(/blocked \? " disabled"/);
    expect(menu).toMatch(/先安装并启动 Docker Desktop/);
  });

  it("tells the user to prepare the environment after switching", () => {
    const fn = modules.match(/async function switchEngine\([\s\S]*?\n\}/)?.[0] ?? "";
    expect(fn).toContain("await setInstanceEngine");
    expect(fn).toContain("构建镜像");
    expect(fn).toContain("安装依赖");
    // 切换失败必须留在界面上，不能只写控制台。
    expect(fn).toContain("describeError(error)");
  });

  it("wires the switch-engine action into the table", () => {
    expect(modules).toMatch(/act: "switch-engine"/);
    expect(modules).toMatch(/node\.dataset\.engine === "docker" \? "docker" : "native"/);
  });

  it("exposes engine and capability flags on the instance view", () => {
    expect(bridge).toMatch(/export type Engine = "native" \| "docker"/);
    expect(bridge).toMatch(/setInstanceEngine\(instanceId: string, engine: Engine\)/);
    expect(bridge).toMatch(/container_supported: boolean/);
    expect(bridge).toMatch(/docker_available: boolean/);
  });
});
