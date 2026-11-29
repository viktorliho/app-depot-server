import { useState } from 'react'
import { apiRequest, idempotencyKey, jsonBody } from './api'
import { LoadingState, PageHeader, ProblemNotice } from './components'
import { useAuth } from './portal'
import { useResource } from './use-resource'
import { platforms, platformName } from './installation-review'

export type Property = {section:string; key:string; allowedValues?:string[]}
export type Source = {id:string; root:string; path:string; type:string; depth?:number; include?:string[]; exclude?:string[]; files?:string[]; encoding?:string; case?:string; properties?:Property[]}
export type Binding = {id:string; status:string; platform:string; hostPlatform:string; releaseVersion?:string; runtime:string; formatId:string; mode:string; sources:Source[]}
export type Group = {id:string; title:string; description?:string; category:string; recommended:boolean; bindings:Binding[]}
export type Manifest = {version:number; groups:Group[]}
type Build = {appId:string; name:string; releaseId:string; version:string|null; platform:string|null}
type Stream = {appId:string; name:string; groupId:string; formatId:string; head:string|null}
type Overview = {builds:Build[]; streams:Stream[]; bytesUsed:number; bytesLimit:number}
type Environment = {releaseId:string; hostPlatform:string; runtime:string}
type Plan = {policyState:string;groupId:string; title:string; description:string; category:string; recommended:boolean; binding:Binding; enabled:boolean; scopeDigest:string; env:Environment}
type Revision = {id:string; createdAt:number; deviceId:string|null; conflict:boolean; restoredFrom:string|null}
const own = '/me/user-data'
const groupPath = (item:Stream) => own+'/apps/'+item.appId+'/groups/'+item.groupId+'/formats/'+item.formatId

export function ScopeList({binding}:{binding:Binding}) {
  return <ul>{binding.sources.map(src=><li key={src.id}><strong>{src.root}</strong> / {src.path}
    {src.type==='directory' && <small>Include {src.include?.join(', ')} · Depth {src.depth}{!!src.exclude?.length && ' · Exclude '+src.exclude.join(', ')}</small>}
    {src.type==='files' && <small>{src.files?.join(', ')}</small>}
    {src.type==='iniProperties/1' && <><small>{src.encoding} · {src.case}</small><ul>{src.properties?.map(p=><li key={p.section+'/'+p.key}>[{p.section}] {p.key} · {p.allowedValues?.length?'Allowed: '+p.allowedValues.join(', '):'Any supported scalar'}</li>)}</ul></>}</li>)}</ul>
}
function RevisionEntries({base,id}:{base:string;id:string}) {
  const entries=useResource(base+id,signal=>apiRequest<{inventory:{source:string;key:string;size:number}[]}>(base+'/revisions/'+id,{authenticated:true,signal}).then(r=>r.value.inventory))
  if(entries.error)return <ProblemNotice error={entries.error}/>
  return <ul>{entries.value?.map((e,i)=><li key={i}><a href={'/api/v1'+base+'/revisions/'+id+'/entries/'+i+'/content'} download>{e.source} / {e.key}</a> · {e.size.toLocaleString()} bytes</li>)}</ul>
}
function History({stream,changed}:{stream:Stream;changed:()=>void}) {
  const csrf=useAuth().state.session!.csrfToken
  const base=groupPath(stream)
  const rows=useResource(base+(stream.head??''),signal=>apiRequest<{items:Revision[]}>(base+'/revisions',{authenticated:true,signal}).then(r=>r.value.items))
  const [error,setError]=useState<unknown>()
  const [details,setDetails]=useState('')
  const [busy,setBusy]=useState(false)
  const act=async(action:string,id?:string)=>{
    if(!window.confirm(action==='delete'?'Permanently delete this group’s cloud history and conflicts?':action==='keepHead'?'Keep the current revision and close this conflict?':'Make this revision current? Its files will be available to your devices.'))return
    setBusy(true);setError(undefined)
    try{
      const deletion=action==='delete'
      await apiRequest(base+(deletion?'/data':'/decisions'),{method:deletion?'DELETE':'POST',csrf,authenticated:true,idempotencyKey:idempotencyKey(),
        ...jsonBody(deletion?{expectedHead:stream.head,confirmGroup:stream.groupId}:{action,sourceRevision:id,expectedHead:stream.head})})
      changed()
    }catch(e){setError(e)}finally{setBusy(false)}
  }
  return <section className="panel"><h3>{stream.name} · {stream.groupId}</h3><p>Data format: {stream.formatId}</p>
    {rows.error!==undefined && <ProblemNotice error={rows.error}/>}
    {error!==undefined && <ProblemNotice error={error}/>}
    <ul className="cloud-history">{rows.value?.map(r=><li key={r.id}><strong>{new Date(r.createdAt*1000).toLocaleString()}</strong> · {r.conflict?'Conflicting revision':r.id===stream.head?'Current':'Historical'}
      <small>{r.deviceId?'Device '+r.deviceId:'Portal action'}</small>
      <div className="form-actions"><button className="button button-secondary" onClick={()=>setDetails(details===r.id?'':r.id)}>Files</button>
      {r.id!==stream.head && <button disabled={busy} className="button button-secondary" onClick={()=>void act(r.conflict?'useAlternative':'restore',r.id)}>{r.conflict?'Use this version':'Restore'}</button>}
      {r.conflict && <button disabled={busy} className="button button-secondary" onClick={()=>void act('keepHead',r.id)}>Keep current</button>}</div>
      {details===r.id&&<RevisionEntries base={base} id={r.id}/>}</li>)}</ul>
    <button className="button button-danger" disabled={busy} onClick={()=>void act('delete')}>Delete cloud history</button></section>
}
export function AdminCloudPolicy({app}:{app?:string}) {
  const csrf=useAuth().state.session!.csrfToken
  const path='/admin/user-data/'+(app?'apps/'+app+'/':'')+'policy'
  const policy=useResource(path,signal=>apiRequest<{enabled:boolean}>(path,{signal,authenticated:true}).then(r=>r.value))
  const [error,setError]=useState<unknown>()
  const [busy,setBusy]=useState(false)
  async function toggle(){
    setBusy(true);setError(undefined)
    try{await apiRequest(path,{method:'PUT',authenticated:true,csrf,...jsonBody({enabled:!policy.value!.enabled})});policy.retry()}catch(e){setError(e)}finally{setBusy(false)}
  }
  return <section className="panel"><h2>Cloud Saves policy</h2>{policy.value&&<label><input type="checkbox" checked={policy.value.enabled} disabled={busy} onChange={()=>void toggle()}/> Allow synchronization {app?'for this application':'on this server'}</label>}{(error||policy.error)?<ProblemNotice error={error||policy.error}/>:null}</section>
}
const policyLabels:Record<string,string>={enabledByDefault:'Enabled by default',explicitlyEnabled:'Enabled by you',disabledByDefault:'Optional · disabled by default',disabledByUser:'Disabled by you',disabledByAdministrator:'Disabled by administrator',unsupported:'Unsupported binding',reviewRequired:'Scope review required'}
function AvailableGroups({build}:{build:Build}) {
  const csrf=useAuth().state.session!.csrfToken
  const [host,setHost]=useState(build.platform??'linux/x86_64')
  const [runtime,setRuntime]=useState('native')
  const [error,setError]=useState<unknown>()
  const [busy,setBusy]=useState(false)
  const path=own+'/apps/'+build.appId
  const url=path+'/declaration?'+new URLSearchParams({releaseId:build.releaseId,hostPlatform:host,runtime})
  const plans=useResource(url,signal=>apiRequest<{groups:Plan[];personalAppEnabled:boolean;administrativelyEnabled:boolean}>(url,{authenticated:true,signal}).then(r=>r.value))
  async function toggle(p:Plan){
    setError(undefined);setBusy(true)
    try{await apiRequest(path+'/groups/'+p.groupId+'/preferences/'+p.binding.id,{method:'PUT',csrf,authenticated:true,...jsonBody({env:p.env,scopeDigest:p.scopeDigest,enabled:!p.enabled})})
      plans.retry()
    }catch(e){setError(e)}finally{setBusy(false)}
  }
  async function toggleApp(){
    setBusy(true);setError(undefined)
    try{await apiRequest(path+'/policy',{method:'PUT',authenticated:true,csrf,...jsonBody({enabled:!plans.value!.personalAppEnabled})});plans.retry()}catch(e){setError(e)}finally{setBusy(false)}
  }
  return <>{plans.value&&<label><input type="checkbox" disabled={busy} checked={plans.value.personalAppEnabled} onChange={()=>void toggleApp()}/> Use Cloud Saves for this application</label>}<div className="form-actions"><label>Host platform<select value={host} onChange={e=>setHost(e.target.value)}>{platforms.map(p=><option key={p} value={p}>{platformName(p)}</option>)}</select></label>
    <label>Execution runtime<select value={runtime} onChange={e=>setRuntime(e.target.value)}>{['native','wine','proton'].map(x=><option key={x}>{x}</option>)}</select></label></div>
    {plans.loading?<LoadingState/>:plans.error?<ProblemNotice error={plans.error}/>:!plans.value?.groups.length?<p>No binding for this environment.</p>:plans.value.groups.map(p=><article className="panel" key={p.groupId}>
      <h3>{p.title}</h3><p>{p.category} · {p.binding.mode}{p.recommended?' · Recommended':''}</p><p>{p.description}</p><p>{policyLabels[p.policyState]}</p><details><summary>Synchronization scope</summary><ScopeList binding={p.binding}/></details>
      {p.binding.status!=='approved'?<p>Candidate awaiting verification</p>:<button className={p.enabled?'button button-secondary':'button button-primary'} disabled={busy||!plans.value?.personalAppEnabled||!plans.value?.administrativelyEnabled} onClick={()=>void toggle(p)}>{p.enabled?'Disable synchronization':p.policyState==='reviewRequired'?'Approve reviewed scope':'Enable synchronization'}</button>}
    </article>)}{error!==undefined&&<ProblemNotice error={error}/>}</>
}
export function CloudPage(){
  const data=useResource('personal-cloud',signal=>apiRequest<Overview>(own,{authenticated:true,signal}).then(r=>r.value))
  const [id,setId]=useState('')
  const build=data.value?.builds.find(b=>b.releaseId===id)??data.value?.builds[0]
  return <><PageHeader title="Cloud Saves" description="Your game progress and portable settings."/>
    {data.loading?<LoadingState/>:data.error?<ProblemNotice error={data.error} retry={data.retry}/>:<>
    <section className="panel"><h2>Available groups</h2>{build?<><label>Application build<select value={build.releaseId} onChange={e=>setId(e.target.value)}>{data.value!.builds.map(b=><option key={b.releaseId} value={b.releaseId}>{b.name} · {b.version} · {b.platform}</option>)}</select></label>
      <AvailableGroups key={build.releaseId} build={build}/></>:<p>No accessible build has a user-data declaration.</p>}</section>
    <section className="panel"><h2>My revisions</h2><p>{(data.value!.bytesUsed/1048576).toFixed(2)} of {data.value!.bytesLimit/1048576} MiB used</p>
      {!data.value!.streams.length&&<p>No cloud history yet.</p>}</section>
    {data.value!.streams.map(s=><History key={groupPath(s)} stream={s} changed={data.retry}/>)}</>}</>
}
