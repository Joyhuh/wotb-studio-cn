import { describe, expect, it } from "vitest";
import { initialWorkspace, workspaceReducer } from "./workspace";

function loadedState(path = "Configs/a.yaml") {
  let state = initialWorkspace();
  state = workspaceReducer(state, { type: "OPEN_TAB", path, requestId: 1 });
  return workspaceReducer(state, { type: "LOAD_TEXT", path, requestId: 1, content: "a: 1" });
}

describe("workspaceReducer", () => {
  it("keeps independent drafts across tabs", () => {
    let state = loadedState();
    state = workspaceReducer(state, { type: "EDIT_TAB", path: "Configs/a.yaml", draft: "a: 2" });
    state = workspaceReducer(state, { type: "OPEN_TAB", path: "Shaders/b.slh", requestId: 2 });
    state = workspaceReducer(state, { type: "LOAD_TEXT", path: "Shaders/b.slh", requestId: 2, content: "shader" });

    expect(state.tabs[0].draft).toBe("a: 2");
    expect(state.tabs[0].status).toBe("draft");
    expect(state.activePath).toBe("Shaders/b.slh");
  });

  it("ignores stale read responses", () => {
    let state = initialWorkspace();
    state = workspaceReducer(state, { type: "OPEN_TAB", path: "a.txt", requestId: 4 });
    state = workspaceReducer(state, { type: "LOAD_TEXT", path: "a.txt", requestId: 3, content: "stale" });
    expect(state.tabs[0].status).toBe("loading");
  });

  it("stages, applies, and reverts files", () => {
    let state = loadedState();
    state = workspaceReducer(state, { type: "EDIT_TAB", path: "Configs/a.yaml", draft: "a: 2" });
    state = workspaceReducer(state, { type: "MARK_STAGED", entries: [{ path: "Configs/a.yaml", content: "a: 2" }] });
    expect(state.stagedPaths).toEqual(["Configs/a.yaml"]);
    expect(state.tabs[0].status).toBe("staged");
    state = workspaceReducer(state, { type: "MARK_APPLIED" });
    expect(state.tabs[0].status).toBe("clean");
    expect(state.stagedPaths).toEqual([]);
  });

  it("selects a neighboring tab when closing the active tab", () => {
    let state = loadedState("a.txt");
    state = workspaceReducer(state, { type: "OPEN_TAB", path: "b.txt", requestId: 2 });
    state = workspaceReducer(state, { type: "CLOSE_TAB", path: "b.txt" });
    expect(state.activePath).toBe("a.txt");
  });

  it("stores pending navigation and persisted panel choices", () => {
    let state = initialWorkspace();
    state = workspaceReducer(state, { type: "SET_LAYOUT", layout: { treeWidth: 410, navCollapsed: true } });
    state = workspaceReducer(state, { type: "SET_PENDING_NAVIGATION", pending: { kind: "exit" } });
    expect(state.layout).toMatchObject({ treeWidth: 410, navCollapsed: true });
    expect(state.pendingNavigation).toEqual({ kind: "exit" });
  });

  it("rejects stale symbol-map responses and preserves pin state", () => {
    let state = initialWorkspace();
    state = workspaceReducer(state, { type: "START_SYMBOL_MAP", symbol: "EXPOSURE", requestId: 8, pinned: true });
    state = workspaceReducer(state, { type: "SET_SYMBOL_MAP", requestId: 7, map: { symbol: "OLD", occurrences: [], missing_includes: [], cycles: [], truncated: false } });
    expect(state.symbolNavigation.symbol).toBe("EXPOSURE");
    expect(state.symbolNavigation.loading).toBe(true);
    expect(state.symbolNavigation.pinned).toBe(true);
  });

  it("stores occurrence selection and reveal targets", () => {
    const occurrence = { path: "Shaders/a.slh", line: 4, column: 3, length: 8, kind: "usage" as const, preview: "useSymbol();" };
    let state = initialWorkspace();
    state = workspaceReducer(state, { type: "START_SYMBOL_MAP", symbol: "mySymbol", requestId: 2, pinned: false });
    state = workspaceReducer(state, { type: "SET_SYMBOL_MAP", requestId: 2, map: { symbol: "mySymbol", occurrences: [occurrence], missing_includes: [], cycles: [], truncated: false } });
    state = workspaceReducer(state, { type: "SET_REVEAL_TARGET", target: { ...occurrence, requestId: 1 } });
    expect(state.symbolNavigation.currentIndex).toBe(0);
    expect(state.symbolNavigation.reveal?.path).toBe("Shaders/a.slh");
  });

  it("keeps typing that happened while a stage write was in flight", () => {
    let state = loadedState();
    state = workspaceReducer(state, { type: "EDIT_TAB", path: "Configs/a.yaml", draft: "a: 2" });
    // The save request captured "a: 2", but the user typed again before it resolved.
    state = workspaceReducer(state, { type: "EDIT_TAB", path: "Configs/a.yaml", draft: "a: 3" });
    state = workspaceReducer(state, { type: "MARK_STAGED", entries: [{ path: "Configs/a.yaml", content: "a: 2" }] });
    expect(state.tabs[0].status).toBe("draft");
    expect(state.tabs[0].original).toBe("a: 2");
    expect(state.tabs[0].draft).toBe("a: 3");
    expect(state.stagedPaths).toContain("Configs/a.yaml");

    state = workspaceReducer(state, { type: "MARK_STAGED", entries: [{ path: "Configs/a.yaml", content: "a: 3" }] });
    expect(state.tabs[0].status).toBe("staged");
    expect(state.tabs[0].original).toBe("a: 3");
  });

  it("never turns binary or error tabs into editable clean documents", () => {
    let state = initialWorkspace();
    state = workspaceReducer(state, { type: "OPEN_TAB", path: "3d/Tanks/x.dds", requestId: 1 });
    state = workspaceReducer(state, { type: "LOAD_BINARY", path: "3d/Tanks/x.dds", requestId: 1, size: 123456 });
    state = workspaceReducer(state, { type: "OPEN_TAB", path: "Configs/broken.yaml", requestId: 2 });
    state = workspaceReducer(state, { type: "LOAD_ERROR", path: "Configs/broken.yaml", requestId: 2, error: "boom" });
    state = workspaceReducer(state, { type: "OPEN_TAB", path: "Configs/loading.yaml", requestId: 3 });

    state = workspaceReducer(state, { type: "SET_STAGED_PATHS", paths: [] });
    expect(state.tabs.map((tab) => tab.status)).toEqual(["binary", "error", "loading"]);
  });

  it("keeps a newer draft intact while refreshing backend staged paths", () => {
    let state = loadedState();
    state = workspaceReducer(state, { type: "EDIT_TAB", path: "Configs/a.yaml", draft: "a: 2" });
    state = workspaceReducer(state, { type: "SET_STAGED_PATHS", paths: ["Configs/a.yaml"] });
    expect(state.tabs[0].status).toBe("draft");
    state = workspaceReducer(state, { type: "SET_STAGED_PATHS", paths: [] });
    expect(state.tabs[0].draft).toBe("a: 2");
    expect(state.tabs[0].status).toBe("draft");
  });

  it("invalidates an in-flight symbol map when the map is cleared", () => {
    let state = initialWorkspace();
    state = workspaceReducer(state, { type: "START_SYMBOL_MAP", symbol: "OLD", requestId: 5, pinned: false });
    state = workspaceReducer(state, { type: "CLEAR_SYMBOL_MAP" });
    state = workspaceReducer(state, {
      type: "SET_SYMBOL_MAP",
      requestId: 5,
      map: { symbol: "OLD", occurrences: [], missing_includes: [], cycles: [], truncated: false },
    });
    expect(state.symbolNavigation.map).toBe(null);
    expect(state.symbolNavigation.symbol).toBe(null);
  });
});
