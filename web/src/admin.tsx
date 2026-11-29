import {AdminCloudPolicy} from './cloud'
import { NewPassword, validPassword } from './password'
import { MetadataSettings } from './enrichment'
import { useEffect, useRef, useState, type FormEvent } from 'react'
import { apiRequest, idempotencyKey, jsonBody, resource, type Diagnostics, type Page, type ServerSettings, type User } from './api'
import { ActionLink, EmptyState, LoadingState, PageHeader, ProblemNotice, StatusBadge, TechnicalDetails } from './components'
import { ConfirmDialog } from './management'
import { useAuth } from './portal'
import { useResource } from './use-resource'

type ImportSource = { id: string; displayName: string; kind: 'Inbox' | 'Configured'; containerPath: string;
  available: boolean; importReadOnly: boolean }

export function ImportSourcesPage() {
  const sources = useResource('admin-import-sources', signal => apiRequest<{ items: ImportSource[] }>('/admin/import-sources', { authenticated: true, signal }).then(result => result.value))
  return <><PageHeader title="Import sources" description="Approved locations for Server-side Artifact Import." actions={<button className="button button-secondary" onClick={sources.retry}>Refresh</button>} />
    <section className="panel"><h2>App Depot Inbox</h2><p>The default Inbox is a persistent landing directory next to the managed data root. App Depot creates the directory when permitted. The import browser never writes or deletes source content; the container needs filesystem write access only to create the directory. The Inbox is not CAS, a backup member, a ZFS dataset, or an SMB share.</p>
      <p>To expose it through SMB or NFS, an operator must configure a host share. A separate host dataset can be mounted at the Inbox container path; changing mounts requires a container restart.</p></section>
    {sources.loading ? <LoadingState /> : sources.error ? <ProblemNotice error={sources.error} retry={sources.retry} /> :
      <section className="panel"><h2>Configured sources</h2><div className="table-wrap"><table><thead><tr><th>Source</th><th>Availability</th><th>Import access</th><th>Container path</th></tr></thead><tbody>
        {sources.value!.items.map(source => <tr key={source.id}><td><strong>{source.displayName}</strong><small>{source.kind === 'Inbox' ? 'Built-in, Server Admin only' : 'Operator-configured root'}</small></td>
          <td><StatusBadge value={source.available ? 'Available' : 'Unavailable'} /></td><td>{source.importReadOnly ? 'Read-only operations' : 'Unknown'}</td><td><code>{source.containerPath}</code></td></tr>)}
      </tbody></table></div><p className="subtle">Configured roots are read by App Depot; the Server does not verify the host mount mode. Mount external sources read-only and set `APP_DEPOT_IMPORT_ROOTS` in the container configuration. An unavailable Inbox requires a writable parent or a mounted directory at its container path. These settings cannot be changed from the Portal.</p>
      {sources.value!.items.some(source => source.available) && <ActionLink to="/artifacts/new-app?source=server" secondary>Add Artifact from server storage</ActionLink>}
      </section>}
  </>
}

function UserEditor({ id, changed, deleted }: { id: string; changed: () => void; deleted: () => void }) {
  const { state, refresh } = useAuth()
  const current = useResource(`admin-user:${id}`, signal => resource<User>(`/users/${id}`, signal))
  const [publish, setPublish] = useState(false)
  const [admin, setAdmin] = useState(false)
  const [name, setName] = useState('')
  const [display, setDisplay] = useState('')
  const [enabled, setEnabled] = useState(true)
  const [newPassword, setNewPassword] = useState('')
  const [error, setError] = useState<unknown>()
  const [notice, setNotice] = useState('')
  useEffect(() => { if (current.value) { setPublish(current.value.value.publishPermission); setAdmin(current.value.value.serverAdmin); setName(current.value.value.username); setDisplay(current.value.value.displayName ?? current.value.value.username); setEnabled(current.value.value.status !== "disabled") } }, [current.value])
  async function save() {
    setError(undefined); setNotice('')
    try {
      await apiRequest(`/users/${id}`, { method: 'PATCH', authenticated: true, csrf: state.session!.csrfToken,
        ifMatch: current.value!.etag, ...jsonBody({ publishPermission: publish, serverAdmin: admin, ...(name !== current.value!.value.username ? {username: name} : {}), displayName: display, enabled }) })
      setNotice('Account updated.'); current.retry(); changed()
      if (state.session!.user.id === id) refresh()
    } catch (failure) { setError(failure); throw failure }
  }
  async function revoke() {
    setError(undefined); setNotice('')
    try {
      await apiRequest<void>(`/users/${id}/token`, { method: 'DELETE', authenticated: true, csrf: state.session!.csrfToken })
      setNotice('Personal API token revoked, if one was active.')
    } catch (failure) { setError(failure); throw failure }
  }
  return <section className="panel"><h2>Manage user</h2>{current.loading ? <LoadingState /> : current.error ? <ProblemNotice error={current.error} retry={current.retry} /> : <>
    {current.value!.value.lastAdmin && <p>The last active administrator must stay enabled with administrator permission.</p>}
    <div className="form-stack form-panel">
      <label>Username<input value={name} onChange={e => setName(e.target.value)} /></label>
      <label>Display name<input value={display} onChange={e => setDisplay(e.target.value)} /></label>
      <label className="checkbox-row"><input type="checkbox" checked={enabled} disabled={current.value?.value.lastAdmin} onChange={e => setEnabled(e.target.checked)} />Account enabled</label><label className="checkbox-row"><input type="checkbox" checked={publish} onChange={event => setPublish(event.target.checked)} />Publish permission</label>
      <label className="checkbox-row"><input type="checkbox" checked={admin} disabled={current.value?.value.lastAdmin} onChange={event => setAdmin(event.target.checked)} />Server Admin</label>
      {(publish !== current.value!.value.publishPermission || admin !== current.value!.value.serverAdmin || name !== current.value!.value.username || display !== current.value!.value.displayName || enabled !== (current.value!.value.status !== "disabled")) &&
        <ConfirmDialog label="Save changes" detail={enabled ? `Save changes to ${current.value!.value.username}?` : `Disable ${current.value!.value.username} and revoke their credentials?`} confirm="Apply changes" onConfirm={save} />}
    </div>
    <details><summary>Reset password or delete account</summary>
      <NewPassword label="New password" value={newPassword} change={setNewPassword}/>
      <ConfirmDialog disabled={!validPassword(newPassword)} label="Reset password" detail="Reset the password and revoke all existing credentials?" confirm="Reset password" onConfirm={async()=>{
        await apiRequest('/users/'+id+'/password',{method:'POST',authenticated:true,csrf:state.session!.csrfToken,...jsonBody({newPassword})});setNewPassword('');current.retry();changed();setNotice('Password reset.')
      }}/>
      <ConfirmDialog label="Delete account" disabled={current.value!.value.lastAdmin} detail={'Delete '+current.value!.value.username+' and their personal library preferences?'} confirm="Delete account" onConfirm={async()=>{
        await apiRequest('/users/'+id,{method:'DELETE',authenticated:true,csrf:state.session!.csrfToken,ifMatch:current.value!.etag,...jsonBody({confirmUsername:current.value!.value.username})});deleted()
      }}/></details>
    <div className="section-action"><ConfirmDialog label="Revoke personal token" detail={`Immediately invalidate ${current.value!.value.username}'s personal API token, if active? This does not delete their account or browser sessions.`} confirm="Revoke token" onConfirm={revoke} /></div>
    {error !== undefined && <ProblemNotice error={error} />}{notice && <p className="success-notice" role="status">{notice}</p>}
    <TechnicalDetails><code>User ID: {id}</code></TechnicalDetails>
  </>}</section>
}

export function UsersPage() {
  const { state } = useAuth()
  const [cursor, setCursor] = useState('')
  const [previous, setPrevious] = useState<string[]>([])
  const [revision, setRevision] = useState(0)
  const [selected, setSelected] = useState('')
  const users = useResource(`users:${cursor}:${revision}`, signal => apiRequest<Page<User>>(`/users?pageSize=20${cursor ? `&cursor=${encodeURIComponent(cursor)}` : ''}`, { authenticated: true, signal }).then(result => result.value))
  const [username, setUsername] = useState('')
  const [password, setPassword] = useState('')
  const [publish, setPublish] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  const [notice, setNotice] = useState('')
  const addDialog = useRef<HTMLDialogElement>(null)
  const attempt = useRef<{ fingerprint: string; key: string } | null>(null)
  async function create(event: FormEvent) {
    event.preventDefault()
    const fingerprint = JSON.stringify([username.trim(), publish])
    if (!attempt.current || attempt.current.fingerprint !== fingerprint) attempt.current = { fingerprint, key: idempotencyKey() }
    setBusy(true); setError(undefined); setNotice('')
    try {
      await apiRequest<User>('/users', { method: 'POST', authenticated: true, csrf: state.session!.csrfToken,
        idempotencyKey: attempt.current.key, ...jsonBody({ username: username.trim(), password, publishPermission: publish }) })
      attempt.current = null; setUsername(''); setPassword(''); setPublish(false); addDialog.current?.close()
      setRevision(value => value + 1); setNotice('User created.')
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }
  return <><PageHeader title="Users & Access" description="Manage local accounts and access." actions={<button className="button button-primary" onClick={() => addDialog.current?.showModal()}>Add user</button>}/>
    <dialog ref={addDialog} aria-label="Add user" onCancel={e => { if (busy) e.preventDefault() }} onClose={() => {setPassword(''); setError(undefined)}}><h2>Add user</h2><form className="form-stack" onSubmit={create}>
      <label>Username<input value={username} onChange={event => setUsername(event.target.value)} required maxLength={64} autoComplete="username" /></label>
      <NewPassword label="Initial password" value={password} change={setPassword}/>
      <label className="checkbox-row"><input type="checkbox" checked={publish} onChange={event => setPublish(event.target.checked)} />Grant Publish permission</label>
      <button className="button button-primary" disabled={busy || !username.trim() || !validPassword(password)}>{busy ? 'Creating…' : 'Create user'}</button><button type="button" className="button button-secondary" disabled={busy} onClick={() => addDialog.current?.close()}>Cancel</button></form>
      {error !== undefined && <ProblemNotice error={error} />}</dialog>{notice && <p role="status">{notice}</p>}
    <section className="panel"><h2>Accounts</h2>{users.loading ? <LoadingState /> : users.error ? <ProblemNotice error={users.error} retry={users.retry} /> : <>
      {!users.value!.items.length ? <EmptyState title="No users on this page" detail="Create a local account to add one." /> : <div className="table-wrap"><table><thead><tr><th>Username</th><th>Access</th><th>Status</th><th>Sessions</th><th>Action</th></tr></thead><tbody>{users.value!.items.map(user => <tr key={user.id}><td><strong>{user.username}</strong><small>{user.displayName}</small></td><td>{user.serverAdmin ? 'Administrator' : user.publishPermission ? 'Publisher' : 'User'}</td><td>{user.status}</td><td>{user.activeSessions}</td><td><button className="text-button" onClick={() => setSelected(user.id)}>Manage</button></td></tr>)}</tbody></table></div>}
      <div className="pagination"><button className="button button-secondary" disabled={!cursor} onClick={() => { const stack = [...previous]; setCursor(stack.pop() || ''); setPrevious(stack) }}>Previous page</button>
        <button className="button button-secondary" disabled={!users.value!.nextCursor} onClick={() => { setPrevious(value => [...value, cursor]); setCursor(users.value!.nextCursor!) }}>Next page</button></div>
    </>}</section>
    <details><summary>About access permissions</summary><p>Administrators manage all applications and server settings. Publishers can create Apps and publish Releases. Owners retain management access to their Apps when publishing permission is removed.</p></details>
    {selected && <UserEditor deleted={() => {setSelected(''); users.retry()}} key={selected} id={selected} changed={() => setRevision(value => value + 1)} />}
  </>
}

export function DiagnosticsPage() {
  const diagnostics = useResource('admin-diagnostics', signal => apiRequest<Diagnostics>('/admin/diagnostics', { authenticated: true, signal }).then(result => result.value))
  const value = diagnostics.value
  return <><PageHeader title="Diagnostics" description="Current redacted Server aggregates." actions={<button className="button button-secondary" onClick={diagnostics.retry}>Refresh</button>} />
    {diagnostics.loading ? <LoadingState /> : diagnostics.error ? <ProblemNotice error={diagnostics.error} retry={diagnostics.retry} /> : <>
      <section className="panel"><h2>Server state</h2><dl className="facts"><div><dt>Readiness</dt><dd><StatusBadge value={value!.readiness} /></dd></div><div><dt>Recovery</dt><dd><StatusBadge value={value!.recovery} /></dd></div><div><dt>Migration</dt><dd><StatusBadge value={value!.migration} /></dd></div><div><dt>Storage pressure</dt><dd><StatusBadge value={value!.storagePressure} /></dd></div></dl></section>
      <section className="panel"><h2>Requests</h2><p className="subtle">Current measurement window: {value!.windowSeconds} seconds. These are aggregates, not a history.</p><dl className="facts"><div><dt>Request failures</dt><dd>{value!.requestFailures}</dd></div><div><dt>95th percentile latency</dt><dd>{value!.requestLatencyMsP95} ms</dd></div></dl></section>
      <section className="panel"><h2>Active work and cleanup</h2><dl className="facts"><div><dt>Active uploads</dt><dd>{value!.activeUploads}</dd></div><div><dt>Active transfers</dt><dd>{value!.activeTransfers}</dd></div><div><dt>Pending cleanup</dt><dd>{value!.pendingCleanup}</dd></div><div><dt>Retryable cleanup failures</dt><dd>{value!.retryableCleanup}</dd></div><div><dt>Backups running</dt><dd>{value!.backupsRunning}</dd></div><div><dt>Backups failed</dt><dd>{value!.backupsFailed}</dd></div></dl></section>
    </>}
  </>
}

export function ServerSettingsPage() {
  const { state } = useAuth()
  const current = useResource('admin-settings', signal => resource<ServerSettings>('/settings', signal))
  const [anonymous, setAnonymous] = useState(false)
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  const [notice, setNotice] = useState('')
  useEffect(() => { if (current.value) setAnonymous(current.value.value.anonymousReadEnabled) }, [current.value])
  async function save(event: FormEvent) {
    event.preventDefault(); setBusy(true); setError(undefined); setNotice('')
    try {
      await apiRequest('/settings', { method: 'PATCH', authenticated: true, csrf: state.session!.csrfToken,
        ifMatch: current.value!.etag, ...jsonBody({ anonymousReadEnabled: anonymous }) })
      current.retry(); setNotice('Server settings saved.')
    } catch (failure) { setError(failure) } finally { setBusy(false) }
  }
  return <><PageHeader title="Server Settings" description="Dynamic settings available through the Server API." />
    {current.loading ? <LoadingState /> : current.error ? <ProblemNotice error={current.error} retry={current.retry} /> : <section className="panel form-panel"><h2>Anonymous read access</h2>
      <p>When enabled, unauthenticated clients may read the Public Published catalog and content. Private Apps and Draft content remain protected. This setting does not make HTTP confidential.</p>
      <form className="form-stack" onSubmit={save}><label className="checkbox-row"><input type="checkbox" checked={anonymous} onChange={event => setAnonymous(event.target.checked)} />Enable anonymous read</label>
        <button className="button button-primary" disabled={busy || anonymous === current.value!.value.anonymousReadEnabled}>{busy ? 'Saving…' : 'Save setting'}</button></form>
      {error !== undefined && <ProblemNotice error={error} />}{notice && <p className="success-notice" role="status">{notice}</p>}
      <p className="subtle">TLS, proxy trust, data-root paths, container UID/GID and other deployment settings are configured outside this page and may require a container restart.</p>
    </section>}
    <AdminCloudPolicy/><MetadataSettings/>
  </>
}
