import { describe, expect, it, vi } from "vitest";
import { flushPromises, mount } from "@vue/test-utils";

import { ApiError } from "../../api/errors";
import type { Project } from "../../api/schemas";
import ProjectManager from "./ProjectManager.vue";

function makeProject(overrides: Partial<Project> = {}): Project {
  return {
    id: "project-1",
    tenant_id: "tenant",
    name: "默认项目",
    color: "#64748b",
    is_default: true,
    created_at: "2026-12-09T00:00:00Z",
    ...overrides,
  };
}

const DEFAULT_PROJECT = makeProject();
const WEB_PROJECT = makeProject({
  id: "project-2",
  name: "Web",
  color: "#3b82f6",
  is_default: false,
});

function mountManager(overrides: {
  create?: (input: { name: string; color?: string }) => Promise<Project>;
  update?: (id: string, input: { name?: string; color?: string }) => Promise<Project>;
  remove?: (id: string) => Promise<void>;
} = {}) {
  return mount(ProjectManager, {
    props: {
      projects: [DEFAULT_PROJECT, WEB_PROJECT],
      create: overrides.create ?? vi.fn(async (input) => makeProject({ ...input, is_default: false })),
      update: overrides.update ?? vi.fn(async () => WEB_PROJECT),
      remove: overrides.remove ?? vi.fn(async () => undefined),
    },
  });
}

describe("ProjectManager", () => {
  it("creates a project with a trimmed name and chosen color", async () => {
    const create = vi.fn(async (input: { name: string; color?: string }) =>
      makeProject({ id: "new", name: input.name, color: input.color ?? "#000000", is_default: false }),
    );
    const wrapper = mountManager({ create });

    await wrapper.find("input[aria-label='新项目名称']").setValue("  Web  ");
    await wrapper.find("input[aria-label='新项目颜色']").setValue("#123456");
    await wrapper.find("form.create-form").trigger("submit");
    await flushPromises();

    expect(create).toHaveBeenCalledWith({ name: "Web", color: "#123456" });
  });

  it("surfaces a duplicate name from the backend", async () => {
    const create = vi.fn(async () => {
      throw new ApiError({
        status: 422,
        code: "validation_failed",
        message: "Validation failed",
        fields: { name: "duplicate" },
      });
    });
    const wrapper = mountManager({ create });

    await wrapper.find("input[aria-label='新项目名称']").setValue("Web");
    await wrapper.find("form.create-form").trigger("submit");
    await flushPromises();

    expect(wrapper.find(".notice.error").text()).toContain("已有同名项目");
  });

  it("renames a project", async () => {
    const update = vi.fn(async () => WEB_PROJECT);
    const wrapper = mountManager({ update });

    const webRow = wrapper.findAll(".project-row")[1];
    await webRow.find("button").trigger("click");
    await wrapper.find("input[aria-label='项目名称']").setValue("Web 2");
    await wrapper.find("form.edit-form").trigger("submit");
    await flushPromises();

    expect(update).toHaveBeenCalledWith("project-2", {
      name: "Web 2",
      color: "#3b82f6",
    });
  });

  it("keeps the default project undeletable and confirms other deletes", async () => {
    const remove = vi.fn(async () => undefined);
    const wrapper = mountManager({ remove });

    const rows = wrapper.findAll(".project-row");
    const defaultDelete = rows[0]
      .findAll("button")
      .find((button) => button.text() === "删除");
    expect(defaultDelete?.attributes("disabled")).toBeDefined();

    const webRow = rows[1];
    const webDelete = webRow.findAll("button").find((button) => button.text() === "删除");
    await webDelete?.trigger("click");
    const confirm = webRow.findAll("button").find((button) => button.text() === "确认删除");
    await confirm?.trigger("click");
    await flushPromises();

    expect(remove).toHaveBeenCalledWith("project-2");
  });
});
