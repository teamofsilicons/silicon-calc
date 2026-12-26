"use client";

import { useRef, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Dialog, DialogContent } from "@/components/silicon-ui/dialog/dialog";
import { Button } from "@/components/silicon-ui/button/button";
import { Input } from "@/components/silicon-ui/input/input";
import { Select } from "@/components/silicon-ui/select/select";
import { useSessionView } from "@/lib/client/session";
import type { ItemRef } from "@/lib/calc/api";
import * as collab from "@/lib/calc/collaboration";
import { usePageLinks } from "@/lib/client/page-links";
import { ApiError } from "@/lib/errors";
import { notify } from "@/lib/notify";
import { PeoplePicker } from "./people";
import styles from "./people.module.css";

const roles = [{value:"viewer",label:"Viewer"}, {value:"commenter",label:"Commenter"}, {value:"editor",label:"Editor"}];
export function useOrganizations() {
  const { account } = useSessionView();
  return useQuery({ queryKey:["organizations",account?.uuid], queryFn:({signal}) => collab.organizations(signal), enabled:!!account, staleTime:15_000, retry:1 });
}

export function GroupSharing({ item }: { item: ItemRef }) {
  const ctx = useOrganizations();
  const grants = useQuery({ queryKey:["group-shares",ctx.data?.account_uuid,item.kind,item.id], queryFn:({signal}) => collab.groupShares(item,signal) });
  const [principal, setPrincipal] = useState("");
  const [role, setRole] = useState<collab.GrantRole>("viewer");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const options = (ctx.data?.share_targets ?? []).map(t => ({value:t.type+":"+t.id, label:t.name+" · "+(t.type === "team" ? "Team · "+t.org_id : "Organization")}));
  async function change(action: () => Promise<unknown>) {
    setBusy(true); setError("");
    try { await action(); await grants.refetch(); notify.success("Group access updated"); }
    catch (e) { setError(ApiError.from(e).message); } finally { setBusy(false); }
  }
  if (!options.length && !grants.data?.items.length) return ctx.isError ? <p role="status">Organization sharing is unavailable.</p> : null;
  return <section className={styles.form} aria-label="Team and organization sharing">
    <h3>Teams and organizations</h3>
    {options.length > 0 && <form className={styles.form} onSubmit={e => {e.preventDefault(); void change(() => collab.shareGroup(item, principal, role));}}>
      <Select label="Share with a group" placeholder="Choose a team or organization" options={options} value={principal} onValueChange={setPrincipal} />
      <Select label="Group access" options={roles} value={role} onValueChange={r => setRole(r as collab.GrantRole)} />
      <Button type="submit" disabled={!principal} loading={busy}>Share with group</Button>
    </form>}
    {grants.isError && <p role="alert">{ApiError.from(grants.error).message}</p>}
    {grants.data?.items.map(g => <div key={g.principal} className={styles.actions}><span>{g.name} · {g.role}</span>
      <Button variant="ghost" size="sm" disabled={busy} onClick={() => void change(() => collab.removeGroup(item,g.principal))}>Remove {g.name}</Button></div>)}
    {error && <p role="alert">{error}</p>}
  </section>;
}

export function OrganizationSettings({ org, open, onOpenChange }: { org: collab.Org; open:boolean; onOpenChange:(v:boolean)=>void }) {
  const links = usePageLinks();
  const cache = useQueryClient();
  const {account} = useSessionView();
  const detail = useQuery({queryKey:["organization",account?.uuid,org.org_id], queryFn:({signal}) => collab.organization(org.org_id,signal), enabled:open});
  const [name,setName] = useState<string | null>(null);
  const [teamName,setTeamName] = useState("");
  const [teamId,setTeamId] = useState("");
  const [memberId,setMemberId] = useState("");
  const [busy,setBusy] = useState(false);
  const [error,setError] = useState("");
  const intent = useRef<{body:string;key:string} | null>(null);
  const d = detail.data;
  const team = d?.teams.find(t => t.id === teamId);
  const available = d?.members.filter(m => !team?.members.includes(m.uuid)) ?? [];
  const member = available.find(m => m.id === memberId);
  async function act(body:Record<string,unknown>) {
    const fingerprint=JSON.stringify(body);
    if (intent.current?.body !== fingerprint) intent.current={body:fingerprint,key:crypto.randomUUID()};
    setBusy(true); setError("");
    try {
      await collab.orgAction(org.org_id,body,intent.current.key); intent.current=null;
      await Promise.all([detail.refetch(),cache.invalidateQueries({queryKey:["organizations",account?.uuid]})]);
      setTeamName(""); setMemberId(""); setName(null); notify.success("Organization settings saved");
    } catch (e) { setError(ApiError.from(e).message); } finally { setBusy(false); }
  }
  return <Dialog open={open} onOpenChange={onOpenChange}><DialogContent title={org.name+" settings"} description={"Work account · "+(account?.id ?? org.org_id)}>
    <div className={styles.form}>{detail.isLoading && <p role="status">Loading organization…</p>}
      {detail.isError && <p role="alert">{ApiError.from(detail.error).message}</p>}
      {d?.capabilities.admin && <form className={styles.form} onSubmit={e => {e.preventDefault();void act({action:"update",name:name?.trim()});}}>
        <Input label="Organization name" value={name ?? d.org.name} onChange={e => setName(e.target.value)} required />
        <Button type="submit" disabled={!name?.trim() || name === d.org.name} loading={busy}>Save name</Button>
      </form>}
      {d?.capabilities.team_structure && <form className={styles.form} onSubmit={e => {e.preventDefault();void act({action:"team_create",name:teamName.trim()});}}>
        <Input label="New team name" value={teamName} onChange={e=>setTeamName(e.target.value)} required/>
        <Button type="submit" disabled={!teamName.trim()} loading={busy}>Create team</Button>
      </form>}
      {!!d?.teams.length && <Select label="Team" placeholder="Choose a team" value={teamId} options={d.teams.map(t=>({value:t.id,label:t.name}))} onValueChange={v=>{setTeamId(v);setMemberId("");}} />}
      {team && d && <><ul className={styles.list}>{team.members.map(uuid => {
        const person = d.members.find(m=>m.uuid===uuid);
        return <li key={uuid}>{person?.display_name || person?.id || "Member"} {person?.id}</li>;
      })}</ul>{(d.capabilities.team_members || d.capabilities.team_admins.includes(team.id)) && <form className={styles.form}
        onSubmit={e=>{e.preventDefault();if(member) void act({action:"team_member_add",team:team.id,member:member.uuid});}}>
        <PeoplePicker label="Add an organization member" value={memberId} onChange={setMemberId} allowed={available}/>
        <Button type="submit" disabled={!member} loading={busy}>Add to team</Button></form>}</>}
      {error && <p role="alert">{error}</p>}
      <a href={`${links.organizations}/`} target="_blank" rel="noreferrer">Open Silicon Organizations</a>
    </div>
  </DialogContent></Dialog>;
}
