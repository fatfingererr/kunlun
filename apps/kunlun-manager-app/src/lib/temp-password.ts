/** The one-time password of an answer, if it carries one. */
export function tempPasswordOf(result: unknown): string | null {
  if (result && typeof result === 'object' && 'temp_password' in result) {
    const v = (result as { temp_password?: unknown }).temp_password
    return typeof v === 'string' && v ? v : null
  }
  return null
}
