import { DiscoveryReview, type DiscoveryReport } from './installation-discovery'
import { depot, strings } from './release-information'
import { useEffect, useId, useMemo, useRef, useState, type FormEvent } from 'react'
import { useOutletContext, useParams } from 'react-router'
import { apiRequest, idempotencyKey, jsonBody, resource, type DepotApp, type FinalizationResult, type Release } from './api'
import { ActionLink, LoadingState, ProblemNotice } from './components'
import { useAuth } from './portal'
import { useResource } from './use-resource'
import type { ServerIngestionMode, IngestionTarget } from './ingestion'

type Root = { id: string; displayName: string; kind: 'Inbox' | 'Configured' }
type Entry = { name: string; entryType: 'File' | 'Directory'; size: number | null }
type Page = { items: Entry[]; nextCursor: string | null }
type Progress = { phase: string; sessionId?: string; filesTotal?: number; filesProcessed?: number;
  bytesTotal?: number; bytesProcessed?: number; result?: FinalizationResult; problem?: { code: string; title: string } }
type Analysis = { setup: string; productName: string; installerVersion: string; installerFormat: string;
  gogGameId: string | null; engine: string; engineVersion: string;
  volumes: { name: string; size: number; sha256: string }[]; installerLanguages: string[];
  languageTaggedFiles: Record<string, number>; redistributableRoots: string[]; candidateExecutables: string[];
  listedFileCount: number; approximateOutputBytes: number | null; unknownActions: string[] }
type AnalysisResult = { proposal?: DiscoveryReport | null; candidates: string[]; analysis: Analysis | null; analysisId: string | null }
type Launch = { platform: string; workingDirectory?: string; arguments: string[] }
const windowsPlatforms = ["windows/x86_64", "windows/aarch64"]
type ReviewHints = { productName: string; applicationVersion: string; candidateExecutable: string; notes: string }
const emptyHints: ReviewHints = { productName: '', applicationVersion: '', candidateExecutable: '', notes: '' }
const enc = encodeURIComponent
function bytes(value: number | null) {
  if (value === null) return 'Directory'
  return value >= 1048576 ? `${(value / 1048576).toFixed(1)} MiB` : value >= 1024 ? `${(value / 1024).toFixed(1)} KiB` : `${value} B`
}
function storedKey(fingerprint: string) {
  try {
    const saved = JSON.parse(sessionStorage.getItem('app-depot-server-import') || 'null') as { fingerprint: string; key: string } | null
    if (saved?.fingerprint === fingerprint) return saved.key
  } catch { /* A new key is safe when browser storage is unavailable. */ }
  const key = idempotencyKey()
  try { sessionStorage.setItem('app-depot-server-import', JSON.stringify({ fingerprint, key })) } catch { /* In-page retry still works. */ }
  return key
}

export function ServerImportPage({ target, mode, onBusyChange }: { target: IngestionTarget; mode: ServerIngestionMode; onBusyChange: (busy: boolean) => void }) {
  const app = useOutletContext<DepotApp | undefined>()
  const { releaseId } = useParams()
  const { state } = useAuth()
  const user = state.session?.user
  const canCreate = !!user && (user.serverAdmin || user.publishPermission)
  const canManage = !!user && (target === 'new-app' ? canCreate : !!app && (user.serverAdmin || user.id === app.ownerId))
  const release = useResource(`import-release:${releaseId || ''}`, signal => target === 'release'
    ? resource<Release>(`/releases/${releaseId}`, signal).then(result => result.value) : Promise.resolve(undefined))
  const targetDeclaration = useResource(`import-release-declaration:${mode + target + releaseId}`, signal =>
    target === 'release' && mode === 'WindowsInstaller'
      ? apiRequest<{ data: unknown }>(`/releases/${releaseId}/declarations`, { authenticated: true, signal }).then(result => result.value)
      : Promise.resolve(undefined))
  const supported = strings(depot(targetDeclaration.value?.data)?.platforms)
  const launchPlatforms = windowsPlatforms.filter(platform => !supported.length || supported.includes(platform))
  const roots = useResource('import-roots', signal => apiRequest<{ items: Root[] }>('/server-imports/roots', { authenticated: true, signal }).then(result => result.value))
  const [rootId, setRootId] = useState('')
  const [path, setPath] = useState('')
  const [cursor, setCursor] = useState('')
  const [previousCursors, setPreviousCursors] = useState<string[]>([])
  const [page, setPage] = useState<Page | null>(null)
  const [loading, setLoading] = useState(false)
  const [browseError, setBrowseError] = useState<unknown>()
  const [selected, setSelected] = useState<{ path: string; type: Entry['entryType']; size: number | null } | null>(null)
  const installer = mode === 'WindowsInstaller'
  const directory = mode === 'BareTree' || installer
  const [analysis, setAnalysis] = useState<AnalysisResult>()
  const [analyzing, setAnalyzing] = useState(false)
  const [setup, setSetup] = useState('')
  const [hints, setHints] = useState(emptyHints)
  const [confirmedLocale, setConfirmedLocale] = useState('')
  const [localizationMode, setLocalizationMode] = useState<'fixed' | 'bundled'>('fixed')
  const [disabledPrerequisites, setDisabledPrerequisites] = useState<string[]>([])
  const [launch, setLaunch] = useState<Launch>()
  const [name, setName] = useState('')
  const [progress, setProgress] = useState<Progress | null>(null)
  const [error, setError] = useState<unknown>()
  const [busy, setBusy] = useState(false)
  const [message, setMessage] = useState('')
  const [result, setResult] = useState<FinalizationResult | null>(null)
  const [published, setPublished] = useState(false)
  const [cancelOperationId, setCancelOperationId] = useState<string | null>(null)
  const cancellationRequested = useRef(false)
  const controller = useRef<AbortController | null>(null)
  const keyRef = useRef<{ fingerprint: string; key: string } | null>(null)
  const availableRoots = roots.value?.items || []
  useEffect(() => { onBusyChange(busy || analyzing) }, [busy, analyzing, onBusyChange])
  useEffect(() => {
    if (availableRoots.length && !availableRoots.some(root => root.id === rootId)) setRootId(availableRoots.find(root => root.id === 'inbox')?.id || availableRoots[0].id)
  }, [availableRoots, rootId])
  useEffect(() => {
    if (!rootId) return
    const signal = new AbortController()
    setLoading(true); setBrowseError(undefined); setPage(null)
    apiRequest<Page>(`/server-imports/roots/${enc(rootId)}/entries?path=${enc(path)}&pageSize=100${cursor ? `&cursor=${enc(cursor)}` : ''}`,
      { authenticated: true, signal: signal.signal })
      .then(response => setPage(response.value))
      .catch(failure => { if (!signal.signal.aborted) setBrowseError(failure) })
      .finally(() => { if (!signal.signal.aborted) setLoading(false) })
    return () => signal.abort()
  }, [rootId, path, cursor])
  useEffect(() => () => controller.current?.abort(), [])
  const reportedLanguages = analysis?.proposal?.sourceObservations?.reportedApplicationLanguages || []
  const canUseReportedLanguages = localizationMode === 'fixed' ? reportedLanguages.length === 1 : reportedLanguages.length > 1
  const targetValue = useMemo(() => target === 'release' ? { releaseId } : target === 'app'
    ? { appId: app?.id, createRelease: true } : { newAppName: name.trim() }, [target, releaseId, app?.id, name])
  function navigateDirectory(next: string) { setPath(next); setCursor(''); setPreviousCursors([]); setSelected(null); setAnalysis(undefined); setSetup(''); setHints(emptyHints); setLaunch(undefined); setConfirmedLocale(''); setLocalizationMode('fixed'); setDisabledPrerequisites([]) }
  function choose(entry: Entry) {
    const chosen = path ? `${path}/${entry.name}` : entry.name
    if (entry.entryType === 'Directory') navigateDirectory(chosen)
    else if (!directory) setSelected({ path: chosen, type: 'File', size: entry.size })
  }
  async function analyze() {
    if (!selected || !installer || analyzing) return
    const abort = new AbortController()
    controller.current = abort
    setAnalyzing(true); setError(undefined); setMessage(''); setProgress(null)
    try {
      const { value } = await apiRequest<AnalysisResult>('/server-imports/windows-installer/analysis', {
        method: 'POST', authenticated: true, csrf: state.session!.csrfToken, signal: abort.signal,
        ...jsonBody({ rootId, path: selected.path, setup: setup || undefined }),
      })
      setAnalysis(value)
      if (!value.analysis?.candidateExecutables.includes(hints.candidateExecutable)) {
        const suggested = value.proposal?.suggestedLaunch || ''
        setHints(current => ({ ...current, candidateExecutable: suggested }))
        setLaunch(suggested && launchPlatforms.length ? { platform: launchPlatforms[0], arguments: [] } : undefined)
      }
      if (value.analysis && target === 'new-app') setName(current => current || value.analysis!.productName)
    } catch (problem) {
      if (abort.signal.aborted) setMessage('Analysis cancelled.')
      else setError(problem)
      setAnalysis(undefined)
    } finally { setAnalyzing(false); controller.current = null }
  }
  async function submit(event: FormEvent<HTMLFormElement>) {
    event.preventDefault()
    if (!selected || !rootId || !user || !canManage || directory !== (selected.type === 'Directory') || (installer && (!analysis?.analysisId || (launch && !launchPlatforms.includes(launch.platform))))) return
    const publish = !installer && (event.nativeEvent as SubmitEvent).submitter instanceof HTMLButtonElement &&
      (event.nativeEvent as SubmitEvent).submitter?.getAttribute('value') === 'publish'
    const request = { rootId, path: selected.path, mode, target: targetValue,
      installerReview: installer && analysis?.analysis ? { setup: analysis.analysis.setup, analysisId: analysis.analysisId, hints, confirmedLocale: localizationMode === 'fixed' ? confirmedLocale.trim() || undefined : undefined,
        confirmedBundledLocales: localizationMode === 'bundled' ? confirmedLocale.split(',').map(tag => tag.trim()) : undefined,
        disabledPrerequisites, entryPoint: hints.candidateExecutable && launch && launchPlatforms.includes(launch.platform) ? launch : undefined } : undefined }
    const fingerprint = JSON.stringify(request)
    const key = keyRef.current?.fingerprint === fingerprint ? keyRef.current.key : storedKey(fingerprint)
    keyRef.current = { fingerprint, key }
    const abort = new AbortController()
    controller.current = abort
    setBusy(true); setError(undefined); setResult(null); setMessage('')
    setPublished(false)
    cancellationRequested.current = false
    setCancelOperationId(null)
    setProgress({ phase: 'Scanning' })
    let newAttemptRequired = false
    let registered: FinalizationResult | null = null
    try {
      const response = await fetch('/api/v1/server-imports', { method: 'POST', credentials: 'same-origin', signal: abort.signal,
        headers: { 'Content-Type': 'application/json', 'X-CSRF-Token': state.session!.csrfToken, 'Idempotency-Key': key }, body: JSON.stringify(request) })
      if (!response.ok) {
        const problem = await response.json().catch(() => ({})) as { title?: string; detail?: string }
        throw new Error(problem.detail || problem.title || `Import request failed (${response.status})`)
      }
      if (!response.body) throw new Error('The Server did not provide import progress.')
      const reader = response.body.getReader()
      const decoder = new TextDecoder()
      let buffered = ''
      let completed: FinalizationResult | null = null
      for (;;) {
        const next = await reader.read()
        if (next.done) break
        buffered += decoder.decode(next.value, { stream: true })
        let boundary: number
        while ((boundary = buffered.indexOf('\n\n')) >= 0) {
          const frame = buffered.slice(0, boundary); buffered = buffered.slice(boundary + 2)
          const data = frame.split('\n').find(line => line.startsWith('data: '))?.slice(6)
          if (!data) continue
          const update = JSON.parse(data) as Progress
          setProgress(update)
          if (update.phase === 'Failed') {
            const problem = update.problem ?? update.result?.problem
            if (problem?.code === 'session_cancelled') setProgress({ ...update, phase: 'Cancelled' })
            newAttemptRequired = ['source_changed', 'hash_mismatch', 'idempotency_conflict', 'session_cancelled'].includes(problem?.code || '')
            if (problem?.code === 'installer_launch_platform') {
              keyRef.current = null
              targetDeclaration.retry()
              try { sessionStorage.removeItem('app-depot-server-import') } catch { /* Browser storage is optional. */ }
            }
            throw new Error(problem?.title || 'Server import failed.')
          }
          if (update.result) completed = update.result
        }
      }
      if (!completed || completed.phase !== 'Completed' || !completed.releaseId) {
        throw new Error('Import did not complete. Retry with the same source to inspect the session.')
      }
      registered = completed
      setResult(completed)
      if (publish) {
        setProgress({ phase: 'Publishing', sessionId: completed.sessionId })
        const current = await resource<Release>(`/releases/${completed.releaseId}`)
        await apiRequest(`/releases/${completed.releaseId}/publish`, { method: 'POST', authenticated: true,
          csrf: state.session!.csrfToken, idempotencyKey: key + '-publish', ifMatch: current.etag })
        setPublished(true)
      }
      setResult(completed); setProgress({ phase: 'Completed', result: completed })
      setMessage(publish ? 'Imported and published.' : 'Imported into a Draft release.')
      try { sessionStorage.removeItem('app-depot-server-import') } catch { /* Browser storage is optional. */ }
      keyRef.current = null
    } catch (failure) {
      if (newAttemptRequired) {
        if (installer && !cancellationRequested.current) setAnalysis(undefined)
        try { sessionStorage.removeItem('app-depot-server-import') } catch { /* Browser storage is optional. */ }
        keyRef.current = null
        setMessage('The previous attempt cannot be resumed. Stabilize the source, then start a new import.')
      }
      if (registered) setMessage('Artifact registered in a Draft release; publication was not completed.')
      if (failure instanceof DOMException && failure.name === 'AbortError') setMessage(current => current || 'Import stream interrupted. Retry the exact request to inspect its upload session.')
      else setError(failure)
      setProgress(current => current && (current.phase === 'Completed' || current.phase === 'Cancelled' || cancellationRequested.current
        ? { ...current, phase: cancellationRequested.current && current.phase !== 'Cancelled' ? 'Cancelling' : current.phase }
        : { ...current, phase: 'Failed' }))
    } finally { setBusy(false); controller.current = null }
  }
  async function cancel() {
    if (analyzing) { controller.current?.abort(); return }
    const requestKey = keyRef.current?.key
    if (!requestKey) return
    try {
      const response = await apiRequest<{ phase?: string; operationId?: string } & Partial<FinalizationResult>>(`/server-imports`, { method: 'DELETE', authenticated: true,
        csrf: state.session!.csrfToken, headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ requestKey }) })
      if (response.value.phase === 'Completed') {
        setResult(response.value as FinalizationResult)
        setProgress({ phase: 'Completed', result: response.value as FinalizationResult })
        setMessage('Registration completed before cancellation. Inspect the result before another action.')
      } else {
        cancellationRequested.current = true
        setProgress(current => current && { ...current, phase: 'Cancelling' })
        setCancelOperationId(response.value.operationId || null)
        setMessage('Cancellation requested. Follow the operation to confirm completion before starting a new import.')
      }
      try { sessionStorage.removeItem('app-depot-server-import') } catch { /* Browser storage is optional. */ }
      keyRef.current = null
      controller.current?.abort()
    } catch (failure) { setError(failure) }
  }
  return <>
    {app?.kind === 'derived' ? <ProblemNotice error={new Error('Configure this Derived release in its recipe editor.')} />
      : !canManage ? <ProblemNotice error={new Error('You do not have permission to import to this target.')} />
      : target === 'release' && release.loading ? <LoadingState />
      : target === 'release' && release.error ? <ProblemNotice error={release.error} retry={release.retry} />
      : target === 'release' && (release.value?.state !== 'Draft' || release.value.appId !== app?.id) ? <ProblemNotice error={new Error('Select a Draft release in this application to import content.')} />
      : roots.loading ? <LoadingState label="Loading import roots…" />
      : roots.error ? <ProblemNotice error={roots.error} retry={roots.retry} />
      : !availableRoots.length ? <section className="panel"><p>No server import roots are available to your account. Ask a Server Admin to configure and permit a read-only root.</p></section>
      : <section className="panel form-panel">
        <h2>Content from server storage</h2><p>Select an approved read-only source. App Depot copies and verifies its bytes into managed storage.</p>
        {installer && <p>Select the directory containing the installer executable (.exe) and any required data files (.bin). Only compatible Inno Setup installers are currently supported.</p>}
        <form className="form-stack" onSubmit={submit}>
          {target === 'new-app' && <label>App name<input value={name} disabled={busy} onChange={event => setName(event.target.value)} required /></label>}
          <label>Import root<select value={rootId} disabled={busy || analyzing} onChange={event => { setRootId(event.target.value); navigateDirectory('') }}>
            {availableRoots.map(root => <option key={root.id} value={root.id}>{root.displayName}</option>)}</select></label>
          <div className="form-actions">
            <button type="button" className="button button-secondary" disabled={busy || analyzing || !path} onClick={() => navigateDirectory(path.split('/').slice(0, -1).join('/'))}>Up one directory</button>
            <span>Location: /{path || ''}</span>
            {directory && <button type="button" className="button button-secondary" disabled={busy || analyzing} onClick={() => { setSelected({ path, type: 'Directory', size: null }); setAnalysis(undefined); setSetup(''); setHints(emptyHints); setLaunch(undefined); setConfirmedLocale(''); setLocalizationMode('fixed'); setDisabledPrerequisites([]) }}>Select this directory</button>}
          </div>
          {loading ? <LoadingState label="Reading source directory…" /> : browseError ? <ProblemNotice error={browseError} /> :
            <table><thead><tr><th scope="col">Name</th><th scope="col">Type</th><th scope="col">Size</th></tr></thead><tbody>
              {page?.items.map(entry => <tr key={entry.name}><td><button type="button" className="link-button" disabled={busy || analyzing || (directory && entry.entryType === 'File')} onClick={() => choose(entry)}>{entry.name}</button></td><td>{entry.entryType}</td><td>{bytes(entry.size)}</td></tr>)}
            </tbody></table>}
          {!loading && !page?.items.length && <p>This directory is empty.</p>}
          {(previousCursors.length > 0 || page?.nextCursor) && <div className="form-actions">
            {previousCursors.length > 0 && <button type="button" className="button button-secondary" disabled={busy} onClick={() => {
              const previous = previousCursors.at(-1) || ''
              setPreviousCursors(current => current.slice(0, -1)); setCursor(previous)
            }}>Previous page</button>}
            {page?.nextCursor && <button type="button" className="button button-secondary" disabled={busy} onClick={() => {
              setPreviousCursors(current => [...current, cursor]); setCursor(page.nextCursor!)
            }}>Next page</button>}
          </div>}
          {selected && <p role="status">Selected {selected.type.toLowerCase()}: {selected.path || '/'} · {bytes(selected.size)}</p>}
          <p className="subtle">The Server never modifies the source. Importing ZIP contents is an explicit choice. Registration creates a Draft release; publication is separate.</p>
          {rootId === 'inbox' && <p className="subtle">App Depot Inbox is a persistent landing area outside managed CAS. Place files there using the host filesystem or an operator-configured share. The import browser is read-only.</p>}
          {installer && selected && <>
            {analysis && analysis.candidates.length > 1 && <label>Setup executable<select value={setup} disabled={busy || analyzing} onChange={event => { setSetup(event.target.value); setAnalysis({ ...analysis, analysis: null, analysisId: null }) }}>
              <option value="">Choose an executable</option>{analysis.candidates.map(candidate => <option key={candidate}>{candidate}</option>)}
            </select></label>}
            <button type="button" className="button button-secondary" disabled={busy || analyzing || (analysis !== undefined && analysis.candidates.length > 1 && !setup)} onClick={() => void analyze()}>Analyze installer</button>
            {analyzing && <><p role="status">Checking installer metadata and verifying data volumes…</p><progress aria-label="Installer analysis in progress" /></>}
            {analysis?.analysis && <InstallerReview report={analysis.analysis} hints={hints} change={setHints} launch={launch} setLaunch={setLaunch} platforms={launchPlatforms} busy={busy || analyzing} />}
            {analysis?.analysis && <fieldset disabled={busy || analyzing}><legend>Installation proposal</legend>
              <label>Application localization<select value={localizationMode} onChange={event => {
                setLocalizationMode(event.target.value === 'bundled' ? 'bundled' : 'fixed'); setConfirmedLocale('')
              }}><option value="fixed">Unknown or one confirmed language</option><option value="bundled">Confirmed bundled languages</option></select></label>
              <label>{localizationMode === 'fixed' ? 'Confirmed application language' : 'Confirmed bundled language identifiers'}
                <input value={confirmedLocale} required={localizationMode === 'bundled'} maxLength={localizationMode === 'fixed' ? 80 : 2624}
                  placeholder={localizationMode === 'fixed' ? 'Unknown' : 'en-US,ru-RU'} onChange={event => setConfirmedLocale(event.target.value)} />
              </label>
              {canUseReportedLanguages && <button type="button" className="button button-secondary" onClick={() => setConfirmedLocale(reportedLanguages.join(', '))}>
                Confirm {reportedLanguages.join(', ')}
              </button>}
              <p>Use language identifiers such as ru-RU. Leave the single language blank if it is unknown. Configure file-based language choices after import.</p>
              {analysis.proposal && <DiscoveryReview report={analysis.proposal} disabled={disabledPrerequisites} change={setDisabledPrerequisites} />}
            </fieldset>}
          </>}
          <div className="form-actions"><button className="button button-secondary" value="draft" disabled={busy || analyzing || !!result || !selected || (installer && (!analysis?.analysisId || (launch && !launchPlatforms.includes(launch.platform)))) || (target === 'new-app' && !name.trim())}>Import and save Draft</button>
            {canCreate && !installer && <button className="button button-primary" value="publish" disabled={busy || !!result || !selected || (target === 'new-app' && !name.trim())}>Import and publish</button>}
            {(busy || analyzing) && <button type="button" className="button button-danger" onClick={() => void cancel()}>{analyzing ? 'Cancel analysis' : 'Cancel import'}</button>}</div>
        </form>
        {progress && <section className="upload-status" aria-label="Import progress"><h2>{progress.phase === 'Receiving' ? 'Copying source bytes' : progress.phase === 'ExtractingInstaller' ? 'Extracting and verifying installer' : progress.phase === 'Importing' ? 'Extracting ZIP' : progress.phase === 'Committing' ? 'CAS registration' : progress.phase}</h2>
          {progress.phase === 'Completed' ? <p>Artifact registration completed. {published ? 'The Release is Published.' : 'The Release remains Draft until you publish it.'} The original source remains untouched; removing it later will not remove the registered Artifact. Deleting the App also leaves Inbox content unchanged.</p>
            : progress.phase === 'Failed' ? <p>{result ? 'Artifact registration completed, but publication failed. The Release remains Draft.' : 'Import failed. No incomplete content was registered as an Artifact.'}</p>
            : progress.phase === 'Cancelled' ? <p>Import cancelled. No incomplete content was registered as an Artifact.</p>
            : progress.phase === 'Cancelling' ? <p>Cancellation is in progress. Follow the cancellation operation for its final state.</p>
            : progress.phase === 'Receiving' && progress.filesTotal !== undefined ? <p>{progress.filesProcessed?.toLocaleString()} / {progress.filesTotal.toLocaleString()} files · {bytes(progress.bytesProcessed || 0)} / {bytes(progress.bytesTotal || 0)} acknowledged in staging</p>
            : <p>Server-side work is in progress; this phase has no reliable percentage.</p>}
          {!['Completed', 'Failed', 'Cancelled', 'Cancelling'].includes(progress.phase) && <progress aria-label="Import in progress" />}</section>}
        {message && <p role="status">{message}</p>}
        {error !== undefined && <ProblemNotice error={error} />}
        {cancelOperationId && <ActionLink to={`/operations/${cancelOperationId}`} secondary>View cancellation operation</ActionLink>}
        {result?.appId && <div className="form-actions section-action"><ActionLink to={`/apps/${result.appId}`} secondary>Open application</ActionLink><ActionLink to={`/apps/${result.appId}/releases/${result.releaseId}`} secondary>Open release</ActionLink></div>}
      </section>}
  </>
}

function InstallerReview({ report, hints, change, launch, setLaunch, platforms, busy }: {
  report: Analysis; hints: ReviewHints; change: (value: ReviewHints) => void; launch?: Launch; platforms: string[]; setLaunch: (value?: Launch) => void; busy: boolean
}) {
  const directoryId = useId()
  const [directoryMode, setDirectoryMode] = useState<'target' | 'root' | 'custom'>('target')
  function resetLaunch(enabled: boolean) {
    setDirectoryMode('target')
    setLaunch(enabled && platforms[0] ? { platform: platforms[0], arguments: [] } : undefined)
  }
  return <fieldset className="form-stack" disabled={busy}>
    <legend>Installer review</legend>
    <dl className="facts">
      <div><dt>Product</dt><dd>{report.productName}</dd></div>
      <div><dt>Setup</dt><dd>{report.setup}</dd></div>
      <div><dt>Payload</dt><dd>{report.listedFileCount.toLocaleString()} listed files{report.approximateOutputBytes === null ? '' : ` · approximately ${bytes(report.approximateOutputBytes)}`}</dd></div>
    </dl>
    <details><summary>Installer evidence and source volumes</summary>
      <dl className="facts">
        <div><dt>Format</dt><dd>{report.installerFormat} {report.installerVersion}</dd></div>
        <div><dt>Extractor</dt><dd>{report.engine} {report.engineVersion}</dd></div>
        <div><dt>Installer interface languages</dt><dd>{report.installerLanguages.join(', ') || 'Unknown'}</dd></div>
        <div><dt>Language-tagged files</dt><dd>{Object.entries(report.languageTaggedFiles).map(([language, count]) => `${language} (${count})`).join(', ') || 'None reported'}</dd></div>
        <div><dt>Redistributable directories</dt><dd>{report.redistributableRoots.join(', ') || 'None detected by path'}</dd></div>
      </dl>
      <ul>{report.volumes.map(volume => <li key={volume.name}>{volume.name} · {bytes(volume.size)}</li>)}</ul>
      <ul>{report.unknownActions.map(action => <li key={action}>{action}</li>)}</ul>
    </details>
    <p>All recovered files will be kept together as a Tree Artifact. Installation readiness is unknown.</p>
    <label>Product name override<input value={hints.productName} maxLength={255} onChange={event => change({ ...hints, productName: event.target.value })} /></label>
    <label>Application version (optional)<input value={hints.applicationVersion} maxLength={255} onChange={event => change({ ...hints, applicationVersion: event.target.value })} /></label>
    <label>Candidate launch file<select value={hints.candidateExecutable} onChange={event => {
      change({ ...hints, candidateExecutable: event.target.value })
      resetLaunch(!!event.target.value)
    }}>
      <option value="">Leave unspecified</option>{report.candidateExecutables.map(path => <option key={path}>{path}</option>)}
    </select></label>
    {hints.candidateExecutable && <label className="checkbox-row"><input type="checkbox" checked={!!launch} disabled={!platforms.length && !launch} onChange={event => resetLaunch(event.target.checked)} />Create launch entry point from selected executable</label>}
    {hints.candidateExecutable && !platforms.length && <p>Declare a Windows platform on the Release to create a launch entry point.</p>}
    {launch && !platforms.includes(launch.platform) && <p>Choose a supported Windows platform or disable entry point creation.</p>}
    {launch && <>
      <label>Windows target platform<select value={launch.platform} onChange={event => setLaunch({ ...launch, platform: event.target.value })}>
        {!platforms.includes(launch.platform) && <option value={launch.platform} disabled>{launch.platform} (unavailable)</option>}
        {platforms.map(platform => <option key={platform} value={platform}>{platform === "windows/x86_64" ? "Windows (x86-64)" : "Windows (ARM64)"}</option>)}
      </select></label>
      <div>
        <label htmlFor={directoryId}>Working directory</label>
        <select id={directoryId} value={directoryMode} onChange={event => {
          const mode = event.target.value as typeof directoryMode
          setDirectoryMode(mode)
          setLaunch({ ...launch, workingDirectory: mode === 'target' ? undefined : '' })
        }}>
          <option value="target">Executable folder</option><option value="root">Artifact root</option><option value="custom">Custom directory</option>
        </select>
      </div>
      {directoryMode === 'custom' && <label>Working directory path<input required maxLength={1024} value={launch.workingDirectory || ''} onChange={event => setLaunch({ ...launch, workingDirectory: event.target.value })} /></label>}
      {launch.arguments.map((argument, index) => <div className="form-actions" key={index}>
        <label>Launch argument {index + 1}<input maxLength={4096} value={argument} onChange={event => setLaunch({ ...launch, arguments: launch.arguments.map((value, position) => index === position ? event.target.value : value) })} /></label>
        <button type="button" className="button button-secondary" onClick={() => setLaunch({ ...launch, arguments: launch.arguments.filter((_, position) => index !== position) })}>Remove argument {index + 1}</button>
      </div>)}
      <button type="button" className="button button-secondary" disabled={launch.arguments.length >= 64} onClick={() => setLaunch({ ...launch, arguments: [...launch.arguments, ''] })}>Add launch argument</button>
    </>}
    <label>Installation notes<input value={hints.notes} maxLength={4096} onChange={event => change({ ...hints, notes: event.target.value })} /></label>
  </fieldset>
}
