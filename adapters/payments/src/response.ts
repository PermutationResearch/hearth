/** Owns an HTTP response until its body is consumed or explicitly cancelled. */
export async function useResponse<T>(response: Response, read: (response: Response) => T | Promise<T>): Promise<T> {
  try {
    return await read(response);
  } finally {
    if (!response.bodyUsed) await response.body?.cancel();
  }
}
