/** Error body returned by the backend for every non-2xx response. */
export interface ApiErrorBody {
  error?: {
    code?: string;
    message?: string;
    fields?: Record<string, string>;
    request_id?: string;
  };
}

/** Failure returned by the backend, or by the transport when no body exists. */
export class ApiError extends Error {
  readonly status: number;
  readonly code: string;
  readonly fields: Record<string, string>;
  readonly requestId: string | undefined;

  constructor(options: {
    status: number;
    code: string;
    message: string;
    fields?: Record<string, string>;
    requestId?: string;
  }) {
    super(options.message);
    this.name = "ApiError";
    this.status = options.status;
    this.code = options.code;
    this.fields = options.fields ?? {};
    this.requestId = options.requestId;
  }

  /** Returns the machine-readable code for a specific field, when present. */
  fieldError(field: string): string | undefined {
    return this.fields[field];
  }
}

/** Parses a non-2xx body into an `ApiError`, tolerating malformed payloads. */
export async function toApiError(
  response: Response,
  requestId: string,
): Promise<ApiError> {
  let body: ApiErrorBody | undefined;
  try {
    body = (await response.json()) as ApiErrorBody;
  } catch {
    body = undefined;
  }

  const error = body?.error;
  return new ApiError({
    status: response.status,
    code: error?.code ?? `http_${response.status}`,
    message: error?.message ?? `请求失败（HTTP ${response.status}）`,
    fields: error?.fields,
    requestId:
      error?.request_id ?? response.headers.get("x-request-id") ?? requestId,
  });
}

/** Returns whether `value` is an `ApiError`. */
export function isApiError(value: unknown): value is ApiError {
  return value instanceof ApiError;
}

/** Returns a user-facing message for any thrown value. */
export function errorMessage(value: unknown): string {
  if (value instanceof Error) {
    return value.message;
  }
  return String(value);
}
