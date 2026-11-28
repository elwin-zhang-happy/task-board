/** Generates a UUID, falling back for WebViews without `crypto.randomUUID`. */
export function newRequestId(): string {
  try {
    return crypto.randomUUID();
  } catch {
    return `${Date.now().toString(16)}-${Math.random().toString(16).slice(2)}`;
  }
}
