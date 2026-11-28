import { NewPassword, validPassword } from './password'
import { Link } from 'react-router'
import { useState } from 'react'
import { apiRequest } from './api'
import { ProblemNotice } from './components'
import { ConfirmDialog } from './management'
import { useAuth } from './portal'
import { useResource } from './use-resource'

type Session = { id: string; name: string; kind: string; current: boolean; clientType: string; platform: string; createdAt: number; lastActivity: number; expiresAt: number }
type Preview = { account: string; name: string; platform: string; clientType: string }
export function PersonalAccount({section}: {section: 'Profile' | 'Security' | 'Devices'}) {
  const { state, signedOut } = useAuth()
  const session = state.session!
  const devices = useResource('devices:' + session.user.id, signal => apiRequest<{items: Session[]}>('/me/sessions', { authenticated: true, signal }).then(r => r.value))
  const me = useResource('profile:' + session.user.id, signal => apiRequest<{displayName: string}>('/me', { authenticated: true, signal }).then(r => r.value))
  const [name, setName] = useState<string>()
  const [currentPassword, setCurrentPassword] = useState('')
  const [newPassword, setNewPassword] = useState('')
  const [code, setCode] = useState('')
  const [preview, setPreview] = useState<Preview>()
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  const [notice, setNotice] = useState('')
  async function request<T>(path: string, method: string, body?: unknown) {
    return (await apiRequest<T>(path, { method, authenticated: true, csrf: session.csrfToken,
      ...(body === undefined ? {} : { headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body) }) })).value
  }
  async function run(action: () => Promise<void>) {
    setBusy(true); setError(undefined); setNotice('')
    try { await action() } catch (e) { setError(e) } finally { setBusy(false) }
  }
  async function decide(approve: boolean) {
    await request('/auth/quick-connect/decision', 'POST', { code, approve })
    setPreview(undefined); setCode(''); setNotice(approve ? 'Device approved.' : 'Request denied.')
  }
  return <>
    {error !== undefined && <ProblemNotice error={error}/>}
    {notice && <p role="status">{notice}</p>}
    {section === 'Profile' && <section className="panel form-panel"><h2>Profile</h2><p>{session.user.username} · {session.user.serverAdmin ? 'Administrator' : session.user.publishPermission ? 'Publisher' : 'User'}</p>
      <form className="form-stack" onSubmit={e => { e.preventDefault(); void run(async () => {
        await request('/me/profile', 'PATCH', { displayName: name }); me.retry(); setNotice('Display name updated.')
      }) }}><label>Display name<input value={name ?? me.value?.displayName ?? ''} onChange={e => setName(e.target.value)} required /></label><button className="button button-secondary" disabled={busy || !name}>Save display name</button></form>
      <p><Link to="?section=devices">Connect a device with Quick Connect</Link></p>
    </section>}
    {section === 'Security' && <><section className="panel form-panel"><h2>Change password</h2><form className="form-stack" onSubmit={e => {
      e.preventDefault()
      if (!window.confirm('Change your password and revoke all sessions and your personal API token?')) return
      void run(async () => {
      await request('/me/password', 'POST', { currentPassword, newPassword }); setCurrentPassword(''); setNewPassword(''); signedOut()
    }) }}><label>Current password<input type="password" autoComplete="current-password" required value={currentPassword} onChange={e => setCurrentPassword(e.target.value)}/></label>
      <NewPassword label="New password" value={newPassword} change={setNewPassword}/>
      <p>Changing your password signs out all browsers and devices and revokes your personal API token.</p>
      <button className="button button-secondary" disabled={busy || !validPassword(newPassword)}>Change password and sign out everywhere</button></form></section>
    <section className="panel"><h2>Sessions</h2><ConfirmDialog label="Sign out everywhere" detail="Revoke all sessions and your personal API token?" confirm="Sign out everywhere" onConfirm={async () => { await request('/me/sessions', 'DELETE'); signedOut() }}/></section></>}
    {section === 'Devices' && <><section className="panel"><h2>My Devices</h2>{devices.error ? <ProblemNotice error={devices.error} retry={devices.retry}/> :
      <ul className="compact-list device-list">{devices.value?.items.map(device => <li key={device.id}><strong>{device.name}{device.current && ' · This session'}</strong>
        <span>{[device.clientType, device.platform].filter(Boolean).join(" · ")} · Connected {new Date(device.createdAt * 1000).toLocaleDateString()}</span><span>Last active {new Date(device.lastActivity * 1000).toLocaleString()}</span>
        <ConfirmDialog label="Revoke" detail={`Sign out ${device.name}${device.current ? ' (this session)' : ''}?`} confirm="Sign out device" onConfirm={async () => { await request('/me/sessions/' + device.id, 'DELETE'); if (device.current) signedOut(); else devices.retry() }}/></li>)}</ul>}
    </section>
    <section className="panel form-panel"><h2>Quick Connect</h2><form className="form-stack" onSubmit={e => { e.preventDefault(); void run(async () => setPreview(await request<Preview>('/auth/quick-connect/preview', 'POST', {code}))) }}>
      <label>Code shown on your device<input required minLength={8} maxLength={8} value={code} autoComplete="off" onChange={e => { setPreview(undefined); setCode(e.target.value.toUpperCase()) }}/></label>
      <button className="button button-secondary" disabled={busy || !!preview}>Review device</button></form>
      {preview && <><p>Connect {preview.name} ({preview.clientType}, {preview.platform}) to {preview.account}?</p><div className="form-actions">
        <button className="button button-secondary" disabled={busy} onClick={() => void run(() => decide(true))}>Approve</button>
        <button className="button button-secondary" disabled={busy} onClick={() => void run(() => decide(false))}>Deny</button></div></>}
    </section></>}</>
}
