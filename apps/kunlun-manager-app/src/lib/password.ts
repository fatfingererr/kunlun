/** Minimum length of a password chosen by a user (kunlun-system's password policy, E2301). */
export const MIN_PASSWORD_CHARS = 10

/** The problem with a new password, if any; kunlun-system checks again. */
export function passwordProblem(
  oldPw: string,
  newPw: string,
  confirm: string
): 'auth.pwTooShort' | 'auth.pwMismatch' | 'auth.pwSame' | null {
  if ([...newPw].length < MIN_PASSWORD_CHARS) return 'auth.pwTooShort'
  if (newPw !== confirm) return 'auth.pwMismatch'
  if (newPw === oldPw) return 'auth.pwSame'
  return null
}

/** Whether an optional password typed for someone else is acceptable (empty = one-time password). */
export function optionalPasswordOk(pw: string): boolean {
  return pw === '' || [...pw].length >= MIN_PASSWORD_CHARS
}
