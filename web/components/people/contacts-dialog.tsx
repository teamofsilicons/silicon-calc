"use client";

import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Dialog, DialogContent } from "@/components/silicon-ui/dialog/dialog";
import { Button } from "@/components/silicon-ui/button/button";
import { Input } from "@/components/silicon-ui/input/input";
import { contacts, saveContact } from "@/lib/calc/collaboration";
import { usePageLinks } from "@/lib/client/page-links";
import { ApiError } from "@/lib/errors";
import { notify } from "@/lib/notify";
import { PeoplePicker, PersonLabel } from "./people";
import styles from "./people.module.css";

export function ContactsDialog({ accountId, open, onOpenChange }: { accountId: string; open: boolean; onOpenChange: (open: boolean) => void }) {
  const links = usePageLinks();
  const cache = useQueryClient();
  const [id, setId] = useState("");
  const [name, setName] = useState("");
  const [trust, setTrust] = useState("1");
  const [filter, setFilter] = useState("");
  const [offset, setOffset] = useState(0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const saved = useQuery({ queryKey:["contacts", accountId, filter, offset], queryFn:({signal}) => contacts(filter, offset, signal), enabled:open });
  async function add(event: React.FormEvent) {
    event.preventDefault(); setBusy(true); setError("");
    try {
      const person = await saveContact(id.trim(), name.trim(), Number(trust));
      setName(""); setId(""); setTrust("1"); setFilter(""); setOffset(0);
      await Promise.all([cache.invalidateQueries({queryKey:["contacts",accountId]}), cache.invalidateQueries({queryKey:["people",accountId]})]);
      notify.success(`${person.display_name} added to Contacts`);
    } catch (failure) { setError(ApiError.from(failure).message); } finally { setBusy(false); }
  }
  return <Dialog open={open} onOpenChange={onOpenChange}><DialogContent title="Contacts" description="Saved names, pictures and trust come from your Silicon Contacts address book.">
    <div className={styles.form}>
      <form className={styles.form} onSubmit={add}>
        <PeoplePicker label="Carbon or Silicon" value={id} onChange={setId} placeholder="Name or account ID" />
        <Input label="Saved name" required maxLength={200} value={name} onChange={e => setName(e.target.value)} />
        <Input label="Trust" description="1 · In contacts. 2 · Trusted. Choose any level up to 255." type="number" min={1} max={255} step={1} required value={trust} onChange={e => setTrust(e.target.value)} />
        {error && <p role="alert">{error}</p>}
        <Button type="submit" loading={busy} disabled={!id.trim() || !name.trim()}>Add contact</Button>
      </form>
      <Input label="Find saved contacts" value={filter} onChange={e => {setFilter(e.target.value); setOffset(0);}} />
      {saved.isError && <p role="alert">{ApiError.from(saved.error).message}</p>}
      {saved.isLoading && <p role="status">Loading contacts…</p>}
      {saved.data && <><ul className={styles.list}>{saved.data.items.map(p => <li key={p.uuid}><PersonLabel person={p}/></li>)}</ul>
        {saved.data.total === 0 && <p>{filter ? "No matching contacts." : "Your address book is empty."}</p>}
        <div className={styles.actions}>
          {offset > 0 && <Button variant="secondary" onClick={() => setOffset(Math.max(0,offset-25))}>Previous</Button>}
          {offset+saved.data.items.length < saved.data.total && <Button variant="secondary" onClick={() => setOffset(offset+25)}>Next</Button>}
          <a href={`${links.contacts}/`} target="_blank" rel="noreferrer">Open Silicon Contacts</a>
        </div></>}
    </div>
  </DialogContent></Dialog>;
}
