import { defineStore } from "pinia";

/**
 * UI-only state for the board.
 *
 * Issue and meta objects never live here; they belong to Vue Query so there is
 * exactly one copy of server state. This store only tracks which transient
 * controls are open and which dialog is awaiting confirmation.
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
    /** Last operation failure, shown in a banner above the board. */
    actionError: "" as string,
  }),
  actions: {
    /** Opens a creator for `columnKey`; `null` means the toolbar's `todo` creator. */
    startCreate(columnKey: string | null) {
      this.actionError = "";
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
