import { defineStore } from "pinia";

import {
  emptyFilter,
  normalizeFilter,
  parseFilter,
  type BoardFilter,
} from "../features/board/boardFilters";
import {
  readStoredHiddenColumns,
  readStoredViews,
  sanitizeHiddenColumns,
  toggleHiddenColumn,
  writeStoredHiddenColumns,
  writeStoredViews,
  type SavedView,
} from "../features/board/boardViews";
import {
  readStoredLayout,
  readStoredTableColumns,
  readStoredTableGrouping,
  readStoredTableSort,
  sanitizeTableColumns,
  toggleTableColumn,
  writeStoredLayout,
  writeStoredTableColumns,
  writeStoredTableGrouping,
  writeStoredTableSort,
  type BoardLayout,
  type TableColumnKey,
  type TableGrouping,
  type TableSort,
} from "../features/board/issueTable";

/** Restores the filter from the URL, where the last session left it. */
function initialFilter(): BoardFilter {
  return typeof window === "undefined" ? emptyFilter() : parseFilter(window.location.search);
}

/**
 * UI-only state for the board.
 *
 * Issue and meta objects never live here; they belong to Vue Query so there is
 * exactly one copy of server state. This store tracks transient controls,
 * filters, and the locally persisted view/column preferences.
 */
export const useUiStore = defineStore("ui", {
  state: () => ({
    /** Column key with an open inline creator, or `null` when the top toolbar opened it. */
    creatingColumn: null as string | null,
    /** Whether the toolbar's creator is open. */
    creatingAtTop: false,
    /** Issue id with an open inline editor, or `null`. */
    editingIssueId: null as string | null,
    /** Issue id awaiting archive confirmation, or `null`. */
    archivingIssueId: null as string | null,
    /** Issue id whose detail panel is open, or `null`. M2-01 owns the content. */
    openIssueId: null as string | null,
    /** Issue id highlighted by the `J`/`K` keyboard navigation, or `null`. */
    selectedIssueId: null as string | null,
    /** Status key a dragged card is currently hovering over, or `null`. */
    dragOverColumn: null as string | null,
    /**
     * Active board filter.
     *
     * Restored from the URL at startup (`FR-11`); `useBoard` writes changes
     * back to the URL so a refresh or a shared link restores the same view.
     */
    filter: initialFilter(),
    /**
     * Status keys hidden from the board (`FR-12`).
     *
     * Persisted under `lighthouse-task-board.hiddenColumns`; `toggleColumn` enforces at
     * least three visible columns.
     */
    hiddenColumns: readStoredHiddenColumns(),
    /** Whether columns without issues are rendered. */
    showEmpty: true,
    /** Named views saved on this machine under `lighthouse-task-board.views`. */
    savedViews: readStoredViews(),
    /** Board or table layout; persisted under `lighthouse-task-board.layout`. */
    layout: readStoredLayout(),
    /** Visible table columns, in canonical header order. */
    tableColumns: readStoredTableColumns(),
    /** Table sort; `key: null` keeps the backend's board order. */
    tableSort: readStoredTableSort(),
    /** Table grouping choice. */
    tableGrouping: readStoredTableGrouping(),
    /** Issue ids checked in the table for batch operations. */
    selectedIssueIds: [] as string[],
    /** Anchor row for Shift range selection. */
    lastSelectedIssueId: null as string | null,
    /** Result summary of the last batch, shown above the table. */
    batchNotice: "" as string,
    /** Last operation failure, shown in a banner above the board. */
    actionError: "" as string,
  }),
  actions: {
    /** Replaces the active filter after normalizing its values. */
    setFilter(filter: BoardFilter) {
      this.filter = normalizeFilter(filter);
    },
    /** Clears every filter condition. */
    clearFilter() {
      this.filter = emptyFilter();
    },
    /** Replaces the hidden columns, persisting the sanitized list. */
    setHiddenColumns(hidden: readonly string[], allKeys: readonly string[]) {
      const next = sanitizeHiddenColumns(hidden, allKeys);
      this.hiddenColumns = next;
      writeStoredHiddenColumns(next);
    },
    /**
     * Hides or reveals one column.
     *
     * Refuses changes that would leave fewer than three visible columns.
     */
    toggleColumn(key: string, allKeys: readonly string[]) {
      const next = toggleHiddenColumn(this.hiddenColumns, allKeys, key);
      if (next === null) {
        this.setActionError("至少保留 3 列可见。");
        return;
      }
      this.hiddenColumns = next;
      writeStoredHiddenColumns(next);
    },
    /** Reveals stored columns that no longer fit the metadata. */
    ensureVisibleColumns(allKeys: readonly string[]) {
      if (allKeys.length === 0) {
        return;
      }
      const next = sanitizeHiddenColumns(this.hiddenColumns, allKeys);
      const unchanged =
        next.length === this.hiddenColumns.length &&
        next.every((key, index) => key === this.hiddenColumns[index]);
      if (!unchanged) {
        this.hiddenColumns = next;
        writeStoredHiddenColumns(next);
      }
    },
    /** Shows or hides columns without issues. */
    setShowEmpty(value: boolean) {
      this.showEmpty = value;
    },
    /** Switches between the board and the table, clearing batch selection. */
    setLayout(layout: BoardLayout) {
      if (this.layout === layout) {
        return;
      }
      this.layout = layout;
      writeStoredLayout(layout);
      this.clearIssueSelection();
    },
    /** Replaces the visible table columns, persisting the sanitized list. */
    setTableColumns(columns: readonly TableColumnKey[]) {
      const next = sanitizeTableColumns(columns);
      this.tableColumns = next;
      writeStoredTableColumns(next);
    },
    /** Hides or reveals one table column. */
    toggleTableColumn(key: TableColumnKey) {
      this.actionError = "";
      const next = toggleTableColumn(this.tableColumns, key);
      if (next === null) {
        this.setActionError("表格至少保留一列可见。");
        return;
      }
      this.setTableColumns(next);
    },
    /** Replaces the table sort and persists it. */
    setTableSort(sort: TableSort) {
      this.tableSort = sort;
      writeStoredTableSort(sort);
    },
    /** Replaces the table grouping and persists it. */
    setTableGrouping(grouping: TableGrouping) {
      this.tableGrouping = grouping;
      writeStoredTableGrouping(grouping);
    },
    /** Replaces the checked rows and remembers the Shift anchor. */
    selectIssues(ids: readonly string[], anchor: string | null) {
      this.selectedIssueIds = [...ids];
      this.lastSelectedIssueId = anchor;
    },
    /** Drops every checked row and the anchor. */
    clearIssueSelection() {
      this.selectedIssueIds = [];
      this.lastSelectedIssueId = null;
    },
    /** Shows the last batch summary above the table. */
    setBatchNotice(message: string) {
      this.batchNotice = message;
    },
    /** Clears the batch summary. */
    clearBatchNotice() {
      this.batchNotice = "";
    },
    /** Replaces the locally saved views and persists them. */
    setSavedViews(views: SavedView[]) {
      this.savedViews = views;
      writeStoredViews(views);
    },
    /** Opens a creator for `columnKey`; `null` means the toolbar's `todo` creator. */
    startCreate(columnKey: string | null) {
      this.actionError = "";
      this.openIssueId = null;
      this.creatingColumn = columnKey;
      this.creatingAtTop = columnKey === null;
    },
    /** Closes every open creator. */
    stopCreate() {
      this.creatingColumn = null;
      this.creatingAtTop = false;
    },
    /** Opens the inline editor for `issueId`, closing any other one. */
    startEdit(issueId: string) {
      this.actionError = "";
      this.editingIssueId = issueId;
      this.openIssueId = null;
      this.creatingColumn = null;
      this.creatingAtTop = false;
    },
    /** Closes the inline editor. */
    stopEdit() {
      this.editingIssueId = null;
    },
    /** Marks `issueId` as awaiting archive confirmation. */
    requestArchive(issueId: string) {
      this.actionError = "";
      this.archivingIssueId = issueId;
    },
    /** Dismisses the archive confirmation. */
    cancelArchive() {
      this.archivingIssueId = null;
    },
    /** Opens the detail panel for `issueId`, closing any transient control. */
    openIssue(issueId: string) {
      this.actionError = "";
      this.openIssueId = issueId;
      this.editingIssueId = null;
      this.archivingIssueId = null;
      this.creatingColumn = null;
      this.creatingAtTop = false;
    },
    /** Closes the detail panel. */
    closeIssue() {
      this.openIssueId = null;
    },
    /** Highlights one card for keyboard navigation. */
    selectIssue(issueId: string) {
      this.selectedIssueId = issueId;
    },
    /** Drops the keyboard selection. */
    clearSelection() {
      this.selectedIssueId = null;
    },
    /** Records which column a drag is hovering, or clears it with `null`. */
    setDragOverColumn(columnKey: string | null) {
      this.dragOverColumn = columnKey;
    },
    /** Records an operation failure for visible feedback. */
    setActionError(message: string) {
      this.actionError = message;
    },
    /** Clears the visible operation failure. */
    clearActionError() {
      this.actionError = "";
    },
  },
});
