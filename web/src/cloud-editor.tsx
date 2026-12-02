import {AdminCloudPolicy} from './cloud'
import { useState } from 'react'
import { Link, useOutletContext } from 'react-router'
import { apiRequest, jsonBody, resource, type Declaration, type DepotApp } from './api'
import { LoadingState, PageHeader, ProblemNotice } from './components'
import { useAuth } from './portal'
import { useResource } from './use-resource'
import { platforms } from './installation-review'
import type { Binding, Group, Manifest, Source } from './cloud'

const blankSource = ():Source=>({id:'slots',root:'install',path:'Save',type:'directory',depth:0,include:['*.sav'],exclude:[]})
const blankBinding = ():Binding=>({id:'native',status:'candidate',platform:'linux/x86_64',hostPlatform:'linux/x86_64',runtime:'native',formatId:'native-v1',mode:'observed',sources:[blankSource()]})
const blankGroup = ():Group=>({id:'progress',title:'Game progress',category:'progress',recommended:true,bindings:[blankBinding()]})
const options=(values:string[])=>values.map(s=><option key={s}>{s}</option>)
const split=(s:string)=>s.split('\n').map(v=>v.trim()).filter(Boolean)
function SourceForm({source:s,update}:{source:Source;update:(s:Source)=>void}){
  const change=(v:Partial<Source>)=>update({...s,...v})
  function selection(type:string){
    const fields={id:s.id,path:s.path,root:s.root,type}
    update(type==='iniProperties/1'?{...fields,encoding:'utf8-bom-optional',case:'exact',properties:[{section:'Input',key:'Space',allowedValues:[]}]}:
      type==='directory'?{...fields,depth:0,include:['*.sav'],exclude:[]}:type==='files'?{...fields,files:[]} : fields)
  }
  return <fieldset className="form-stack"><legend>Selection</legend>
    <label>Source identifier<input value={s.id} onChange={e=>change({id:e.target.value})}/></label>
    <label>Portable root<select value={s.root} onChange={e=>change({root:e.target.value})}>{options(['install','managedAppData','gameHome','xdgConfig','xdgData','winDocuments','winSavedGames','winLocalAppData','winRoamingAppData','macApplicationSupport'])}</select></label>
    <label>Relative path<input value={s.path} onChange={e=>change({path:e.target.value})}/></label>
    <label>Selection type<select value={s.type} onChange={e=>selection(e.target.value)}>{options(['file','directory','files','iniProperties/1'])}</select></label>
    {s.type==='directory'&&<><label>Subdirectory depth<input type="number" min="0" max="8" value={s.depth} onChange={e=>change({depth:Number(e.target.value)})}/></label>
      <label>Include patterns (one per line)<textarea defaultValue={s.include?.join('\n')} onBlur={e=>change({include:split(e.target.value)})}/></label>
      <label>Exclude patterns (one per line)<textarea defaultValue={s.exclude?.join('\n')} onBlur={e=>change({exclude:split(e.target.value)})}/></label></>}
    {s.type==='files'&&<label>Selected files (one per line)<textarea defaultValue={s.files?.join('\n')} onBlur={e=>change({files:split(e.target.value)})}/></label>}
    {s.type==='iniProperties/1'&&<><label>Name matching<select value={s.case} onChange={e=>change({case:e.target.value})}>{options(['exact','ascii-insensitive'])}</select></label>
    {s.properties?.map((p,i)=>{
      const edit=(v:Partial<typeof p>)=>change({properties:s.properties!.map((x,n)=>n===i?{...x,...v}:x)})
      return <fieldset key={i}><legend>Property {i+1}</legend><label>Section<input value={p.section} onChange={e=>edit({section:e.target.value})}/></label>
      <label>Key<input value={p.key} onChange={e=>edit({key:e.target.value})}/></label>
      <label>Allowed values (one per line)<textarea defaultValue={p.allowedValues?.join('\n')} onBlur={e=>edit({allowedValues:split(e.target.value)})}/></label>
      <button className="text-button" onClick={()=>change({properties:s.properties?.filter((_,n)=>n!==i)})}>Remove property</button></fieldset>})}
      <button className="button button-secondary" onClick={()=>change({properties:[...s.properties??[],{section:'',key:''}]})}>Add property</button></>}
  </fieldset>
}
type Data = {appDepot?:{userData?:Manifest;userDataSource?:unknown}}
type Stored = {recipeId:string;recipeRevision:number;source:string;userData:Manifest}
function Editor({app,doc,etag,reload}:{app:DepotApp;doc:Declaration;etag:string;reload:()=>void}){
  const session=useAuth().state.session!
  const original=doc.data as Data|null
  const [m,set]=useState<Manifest>(original?.appDepot?.userData??{version:1,groups:[]})
  const [error,setError]=useState<unknown>()
  const [busy,setBusy]=useState(false)
  const changeGroup=(i:number,v:Partial<Group>)=>set({...m,groups:m.groups.map((g,n)=>n===i?{...g,...v}:g)})
  const template=useResource('cloud-template:'+app.id,signal=>session.user.serverAdmin?apiRequest<Stored|null>('/admin/store/apps/'+app.id+'/user-data',{signal,authenticated:true}).then(r=>({item:r.value})):Promise.resolve({item:null}))
  async function save(adopt=false){
    setBusy(true);setError(undefined)
    try{
      if(adopt){
        const t=template.value!.item!
        if(!window.confirm('Apply the reviewed Store template and replace the current user-data groups?'))return
        await apiRequest('/admin/store/'+t.recipeId+'/user-data',{method:'POST',authenticated:true,csrf:session.csrfToken,...jsonBody({appRevision:doc.revisionId,recipeRevision:t.recipeRevision})})
      }else{
        if(!original||typeof original!=='object'||Array.isArray(original)||(original.appDepot!==undefined&&(!original.appDepot||typeof original.appDepot!=='object'||Array.isArray(original.appDepot))))throw new Error('Convert this declaration to an object in the advanced declaration editor first.')
        const depot={...original.appDepot,userData:m}
        delete depot.userDataSource
        await apiRequest('/apps/'+app.id+'/declarations',{method:'PUT',authenticated:true,csrf:session.csrfToken,ifMatch:etag,...jsonBody({data:{...original,appDepot:depot}})})
      }
      reload()
    }catch(e){setError(e)}finally{setBusy(false)}
  }
  return <><section className="panel"><h2>Synchronization groups</h2>{!m.groups.length&&<p>No groups declared.</p>}
   {m.groups.map((g,i)=><details key={i}><summary>{g.title || 'New group'} · {g.category}</summary>
    <div className="form-stack form-panel"><label>Group identifier<input value={g.id} onChange={e=>changeGroup(i,{id:e.target.value})}/></label>
    <label>Group title<input value={g.title} onChange={e=>changeGroup(i,{title:e.target.value})}/></label>
    <label>Description<textarea value={g.description??''} onChange={e=>changeGroup(i,{description:e.target.value})}/></label>
    <label>Category<select value={g.category} onChange={e=>changeGroup(i,{category:e.target.value})}>{options(['progress','controls','preferences','custom'])}</select></label>
    <label><input type="checkbox" checked={g.recommended} onChange={e=>changeGroup(i,{recommended:e.target.checked})}/> Enable by default</label>
    {g.bindings.map((b,j)=>{
      const edit=(v:Partial<Binding>)=>changeGroup(i,{bindings:g.bindings.map((x,n)=>n===j?{...x,...v}:x)})
      return <fieldset className="form-stack" key={j}><legend>Binding {j+1}</legend>
      <label>Binding identifier<input value={b.id} onChange={e=>edit({id:e.target.value})}/></label>
      <label>Compatible format<input value={b.formatId} onChange={e=>edit({formatId:e.target.value})}/></label>
      {([['platform','Build platform',platforms],['hostPlatform','Host platform',platforms],['runtime','Execution runtime',['native','wine','proton']],['mode','Data location',['managed','observed']],['status','Verification',['candidate','approved']]] as const).map(([field,label,values])=><label key={field}>{label}<select value={b[field]} onChange={e=>edit({[field]:e.target.value})}>{options([...values])}</select></label>)}
      <label>Exact release version (optional)<input value={b.releaseVersion??''} onChange={e=>edit({releaseVersion:e.target.value || undefined})}/></label>
      {b.sources.map((src,k)=><div key={k}><SourceForm source={src} update={v=>edit({sources:b.sources.map((x,n)=>n===k?v:x)})}/><button className="text-button" onClick={()=>edit({sources:b.sources.filter((_,n)=>n!==k)})}>Remove selection</button></div>)}
      <button className="button button-secondary" onClick={()=>edit({sources:[...b.sources,blankSource()]})}>Add selection</button>
      <button className="text-button" onClick={()=>changeGroup(i,{bindings:g.bindings.filter((_,n)=>n!==j)})}>Remove binding</button></fieldset>})}
    <button className="button button-secondary" onClick={()=>changeGroup(i,{bindings:[...g.bindings,blankBinding()]})}>Add binding</button>
    <button className="text-button" onClick={()=>set({...m,groups:m.groups.filter((_,n)=>n!==i)})}>Remove group</button></div></details>)}
    <div className="form-actions"><button className="button button-secondary" onClick={()=>set({...m,groups:[...m.groups,blankGroup()]})}>Add group</button>
    <button className="button button-primary" disabled={busy} onClick={()=>void save()}>Validate and save</button></div></section>
    {error!==undefined&&<ProblemNotice error={error}/>}
    {template.error&&<ProblemNotice error={template.error}/>}
    {template.value?.item&&<section className="panel"><h2>Store declaration</h2><p>{template.value.item.recipeId} · Recipe revision {template.value.item.recipeRevision}</p>
      <details><summary>Compare current and proposed scope</summary><h3>Current</h3><pre>{JSON.stringify(original?.appDepot?.userData??{},null,2)}</pre><h3>Store template</h3><pre>{JSON.stringify(template.value.item.userData,null,2)}</pre></details>
      <button className="button button-secondary" disabled={busy} onClick={()=>void save(true)}>Apply Store template</button></section>}
    <details><summary>Source and declaration history</summary><p>{original?.appDepot?.userDataSource?JSON.stringify(original.appDepot.userDataSource):'Managed by the application owner'}</p>
      <Link to={'/apps/'+app.id+'/declarations'}>Open declaration editor and revision history</Link></details></>
}
export function CloudEditor(){
  const app=useOutletContext<DepotApp>()
  const session=useAuth().state.session!
  const doc=useResource('cloud-editor:'+app.id,signal=>resource<Declaration>('/apps/'+app.id+'/declarations',signal))
  if(!session.user.serverAdmin&&session.user.id!==app.ownerId)return <PageHeader title="Access denied"/>
  return <><PageHeader title="User Data" description={app.name}/>{session.user.serverAdmin&&<AdminCloudPolicy app={app.id}/>} {doc.loading?<LoadingState/>:doc.error?<ProblemNotice error={doc.error}/>:<Editor key={doc.value!.value.revisionId} app={app} doc={doc.value!.value} etag={doc.value!.etag} reload={doc.retry}/>}</>
}
