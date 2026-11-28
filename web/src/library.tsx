import { useState } from 'react'
import { Link } from 'react-router'
import { apiRequest, type DepotApp } from './api'
import { ArtworkThumbnail } from './artwork'
import { LoadingState, PageHeader, ProblemNotice } from './components'
import { useAuth } from './portal'
import { useResource } from './use-resource'

type Preference = { appId: string; favorite: boolean; hidden: boolean }

export function LibraryPage() {
  const session = useAuth().state.session!
  const [query, setQuery] = useState('')
  const [filter, setFilter] = useState('all')
  const [busy, setBusy] = useState(false)
  const [error, setError] = useState<unknown>()
  type Entry = DepotApp & { description: string; builds: {platform: string | null; version: string | null}[]; favorite: boolean; hidden: boolean }
  const library = useResource('personal-library:' + session.user.id, signal =>
    apiRequest<{items: Entry[]}>('/me/library', {authenticated: true, signal}).then(r => r.value))
  async function update(p: Preference) {
    setBusy(true)
    setError(undefined)
    try {
      await apiRequest('/me/library/preferences/' + p.appId, { method: 'PUT', authenticated: true, csrf: session.csrfToken,
        headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ favorite: p.favorite, hidden: p.hidden }) })
      library.retry()
    } catch (failure) { setError(failure) }
    finally { setBusy(false) }
  }
  const entries = library.value?.items.map(app => ({ app, pref: {appId: app.id, favorite: app.favorite, hidden: app.hidden} }))
    .filter(({ app, pref }) => app.name.toLowerCase().includes(query.toLowerCase()) && pref.hidden === (filter === 'hidden') && (filter !== 'favorites' || pref.favorite))
  return <><PageHeader title="My Library" /><div className="toolbar">
    <label>Search <input value={query} onChange={e => setQuery(e.target.value)} type="search" /></label>
    <label>Show <select aria-label="Show" value={filter} onChange={e => setFilter(e.target.value)}><option value="all">Library</option><option value="favorites">Favorites</option><option value="hidden">Hidden applications</option></select></label></div>
    {error !== undefined && <ProblemNotice error={error} />}
    {library.error ? <ProblemNotice error={library.error} retry={library.retry} /> : library.loading ? <LoadingState /> : <div className="store-grid">
      {entries?.length === 0 && <p>No matching applications.</p>}
      {entries?.map(({app, pref}) => <article className="panel library-card" key={app.id}><div className="identity-line"><ArtworkThumbnail app={app} /><h2><Link to={'/apps/' + app.id}>{app.name}</Link></h2></div>
        {app.description && <p>{app.description}</p>}
        {app.builds.map(build => <p key={build.platform ?? "unspecified"}>{[build.platform, build.version].filter(Boolean).join(" · ") || "Published release"}</p>)}
        <div className="form-actions"><button className={pref.favorite ? "button button-primary" : "button button-secondary"} disabled={busy} aria-pressed={pref.favorite} onClick={() => void update({ ...pref, favorite: !pref.favorite })}>Favorite</button>
        <button className="button button-secondary" disabled={busy} onClick={() => void update({ ...pref, hidden: !pref.hidden })}>{pref.hidden ? 'Restore to library' : 'Hide'}</button></div>
      </article>)}</div>}</>
}
