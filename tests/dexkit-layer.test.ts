/**
 * DexKit 第四个上游的展示归层回归。
 *
 * 契约里 DexKit 仍是 auxiliary / tooling，但在启动器里它要和输入、模型、输出
 * 并列显示成工具层，并排在总装之前；下载中心分组、筛选也沿用同一口径。
 */

import { describe, expect, it } from "vitest";
import {
  ROLE_ORDER,
  ROLE_TAG,
  ROLE_TITLE,
  UPSTREAM_LAYERS,
  isDexKitModule,
  layerOf,
  layerTitle,
} from "../src/ui/roles.js";

describe("DexKit 工具层", () => {
  it("module_id 末段忽略大小写匹配 dexkit，且不误伤其他模块", () => {
    expect(isDexKitModule("dounai/dexkit")).toBe(true);
    expect(isDexKitModule("local/dexkit")).toBe(true);
    expect(isDexKitModule("Local/DexKit")).toBe(true);
    expect(isDexKitModule("local/dexkit-notes")).toBe(false);
    expect(isDexKitModule("local/aux-notes")).toBe(false);
  });

  it("DexKit 的 auxiliary 归入工具层，其他 auxiliary 仍是旁路", () => {
    expect(layerOf("auxiliary", "local/dexkit")).toBe("dexkit");
    expect(layerOf("auxiliary", "dounai/dexkit")).toBe("dexkit");
    expect(layerOf("auxiliary", "local/aux-notes")).toBe("auxiliary");
    expect(layerOf("llm", "dounai/omninexus")).toBe("llm");
  });

  it("展示顺序是四个上游 → 总装 → 普通旁路", () => {
    expect(ROLE_ORDER).toEqual(["input", "llm", "output", "dexkit", "shell", "auxiliary"]);
    expect(UPSTREAM_LAYERS).toEqual(["input", "llm", "output", "dexkit"]);
    expect(layerTitle("dexkit")).toBe("工具层");
    expect(layerTitle("input")).toBe("输入层");
    expect(ROLE_TITLE.dexkit).toBe("工具");
    expect(ROLE_TAG.dexkit).toBe("DEXKIT");
  });
});
