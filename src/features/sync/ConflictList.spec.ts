import { afterEach, describe, expect, it, vi } from "vitest";
import { mount, type VueWrapper } from "@vue/test-utils";

import ConflictList from "./ConflictList.vue";
import type { SyncConflict } from "../../api/schemas";

const CONFLICT: SyncConflict = {
  id: "conflict-1",
  entity_type: "issue",
  entity_id: "issue-1",
  field: "title",
  local_value: "\"local title\"",
  remote_value: "\"remote title\"",
  winner: "remote",
  remote_device: "01932f7c-0000-7000-8000-000000000001",
  detected_at: "2026-12-11T00:00:00Z",
};

let activeWrapper: VueWrapper | undefined;

function mountList(conflicts: SyncConflict[]) {
  activeWrapper = mount(ConflictList, {
    props: { conflicts },
    attachTo: document.body,
  });
  return activeWrapper;
}

afterEach(() => {
  activeWrapper?.unmount();
  activeWrapper = undefined;
  document.body.innerHTML = "";
  vi.restoreAllMocks();
});

describe("ConflictList", () => {
  it("shows an empty state without conflicts", () => {
    const list = mountList([]);
    expect(list.get('[data-test="sync-conflicts-empty"]').text()).toContain(
      "没有冲突",
    );
  });

  it("unwraps JSON strings for display", () => {
    const list = mountList([{ ...CONFLICT }]);
    const text = list.text();
    expect(text).toContain("本地：local title");
    expect(text).toContain("远端：remote title");
    expect(text).toContain("来自 01932f7c");
  });

  it("copies the local value to the clipboard", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      value: { writeText },
      configurable: true,
    });
    const list = mountList([{ ...CONFLICT }]);

    await list.get('[data-test="sync-conflict-copy"]').trigger("click");
    await Promise.resolve();

    expect(writeText).toHaveBeenCalledWith("local title");
    expect(list.get('[data-test="sync-conflict-copy"]').text()).toBe("已复制");
  });

  it("reports when the clipboard is unavailable", async () => {
    Object.defineProperty(navigator, "clipboard", {
      value: undefined,
      configurable: true,
    });
    const list = mountList([{ ...CONFLICT }]);

    await list.get('[data-test="sync-conflict-copy"]').trigger("click");
    await Promise.resolve();

    expect(list.text()).toContain("无法访问剪贴板");
  });

  it("emits dismiss for the selected conflict", async () => {
    const list = mountList([{ ...CONFLICT }]);
    await list.get('[data-test="sync-conflict-dismiss"]').trigger("click");
    expect(list.emitted("dismiss")?.[0]).toEqual(["conflict-1"]);
  });
});
