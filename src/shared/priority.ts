// Display metadata for issue priorities.

/** Label and color for each accepted priority; text always accompanies color. */
export const PRIORITY_DISPLAY: Record<string, { label: string; color: string }> = {
  urgent: { label: "紧急", color: "#dc2626" },
  high: { label: "高", color: "#ea580c" },
  medium: { label: "中", color: "#ca8a04" },
  low: { label: "低", color: "#0891b2" },
  none: { label: "无", color: "#64748b" },
};

/** Display metadata for a priority key, tolerating unknown values. */
export function priorityDisplay(priority: string): { label: string; color: string } {
  return PRIORITY_DISPLAY[priority] ?? { label: priority, color: PRIORITY_DISPLAY.none.color };
}
