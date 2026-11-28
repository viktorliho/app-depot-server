export const passwordHint = 'Use at least 8 characters (15 or more recommended), up to 1024 UTF-8 bytes.'

export function validPassword(value: string) {
  return Array.from(value).length >= 8 && new TextEncoder().encode(value).length <= 1024
}

export function NewPassword({label, value, change}: {label: string; value: string; change: (value: string) => void}) {
  return <><label>{label}<input type="password" name="new-password" autoComplete="new-password" required
    value={value} onChange={event => {
      const input = event.currentTarget
      input.setCustomValidity(validPassword(input.value) ? '' : passwordHint)
      change(input.value)
    }}/></label><small className="subtle">{passwordHint}</small></>
}
