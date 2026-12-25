"use client";

import { useEffect, useId, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Avatar } from "@/components/silicon-ui/avatar/avatar";
import { Input } from "@/components/silicon-ui/input/input";
import { useSessionView } from "@/lib/client/session";
import { contacts, people, portrait, type Person } from "@/lib/calc/collaboration";
import { lookupAccount } from "@/lib/calc/api";
import { isAccountId } from "@/lib/ids";
import type { Account } from "@/lib/calc/types";
import { fuzzy } from "@/lib/calc/people-filter";
import styles from "./people.module.css";

export function usePeople(term: string, enabled = true, limit = 25) {
  const { account } = useSessionView();
  const [query, setQuery] = useState(term);
  useEffect(() => { const timer = setTimeout(() => setQuery(term), 180); return () => clearTimeout(timer); }, [term]);
  const result = useQuery({ queryKey: ["people", account?.uuid, query, limit], queryFn: ({ signal }) => people(query, signal, limit), enabled: enabled && !!account && term === query, staleTime: 20_000, retry: false });
  return { ...result, data: query === term && account ? result.data : undefined };
}

export function PersonLabel({ person }: { person: Account & Partial<Pick<Person, "photo_id" | "trust">> }) {
  return <span className={styles.person}>
    <Avatar size="sm" name={person.display_name || person.id} src={portrait(person)} />
    <span><strong>{person.display_name || person.id}</strong> <small>{person.id}{person.trust ? ` · Trust ${person.trust}` : ""}</small></span>
  </span>;
}

export function AccountPreview({ id, fallback }: { id: string; fallback?: Account }) {
  const result = usePeople(id, !!id);
  const person = result.data?.resolved ?? fallback;
  if (!person) return null;
  return <PersonLabel person={person} />;
}

/** Many visible person cells share one address-book read. The stored cell stays a canonical ID or email. */
export function PersonChip({ value }: { value: string }) {
  const { account } = useSessionView();
  const id = value.trim().toLowerCase();
  const isId = isAccountId(id);
  const valid = isId || /^[^\s@]+@[^\s@]+$/.test(id);
  const saved = useQuery({
    queryKey: ["contacts", account?.uuid, "cell-profiles"],
    enabled: !!account && valid, staleTime: 30_000, retry: false,
    queryFn: async ({ signal }) => {
      const profiles: Record<string, Person> = Object.create(null);
      let offset = 0;
      while (true) {
        const page = await contacts("", offset, signal, 200);
        for (const person of page.items) {
          profiles[person.id.toLowerCase()] = person;
          if (person.email) profiles[person.email.toLowerCase()] = person;
        }
        offset += page.items.length;
        if (!page.items.length || offset >= page.total) return profiles;
      }
    },
  });
  const profile = valid && account && saved.data?.[id];
  const directory = useQuery({
    queryKey: ["chip-profile", account?.uuid, id],
    enabled: !!account && isId && !profile && !saved.isPending,
    queryFn: ({signal}) => lookupAccount(id, signal), retry: false, staleTime: 60_000,
  });
  const person = profile || (account && directory.data);
  const name = person?.display_name || value || "Person";
  return <><Avatar size="xs" name={name} src={person ? portrait(person) : undefined} /><span title={value}>{name}</span></>;
}

export function PeoplePicker({ label, value, onChange, multiple = false, autoFocus, placeholder, allowed }: {
  label: string; value: string; onChange: (value: string) => void; multiple?: boolean; autoFocus?: boolean; placeholder?: string;
  allowed?: Account[];
}) {
  const uid = useId();
  const [focused, setFocused] = useState(false);
  const [active, setActive] = useState(-1);
  const [dismissed, setDismissed] = useState(false);
  const segments = multiple ? value.split(/,|\s+(?=(?:c:|si:|[^\s,]+@))/i) : [value];
  const term = segments.at(-1)!.trim();
  const previous = segments.slice(0,-1).map(id => id.trim()).filter(Boolean);
  const result = usePeople(term, focused || !!term);
  const resolved = result.data?.resolved;
  const allowedIds = allowed && new Set(allowed.map(a => a.uuid));
  const items = [...(result.data?.items ?? []).filter(p => !allowedIds || allowedIds.has(p.uuid))];
  if (allowed) for (const person of allowed) {
    if (!items.some(p => p.uuid === person.uuid) && fuzzy(term, person.id + " " + person.display_name)) {
      items.push({ ...person, trust: 0, photo_id: null });
    }
  }
  const options = items.filter(p => !previous.includes(p.id)).slice(0, 8);
  const open = focused && !dismissed && options.length > 0;
  function select(person: Person) {
    onChange(multiple ? [...previous, person.id, ""].join(", ") : person.id);
    setDismissed(true); setActive(-1);
  }
  return <div className={styles.picker}>
    <Input label={label} value={value} autoFocus={autoFocus} placeholder={placeholder} autoComplete="off"
      role="combobox" aria-autocomplete="list" aria-expanded={open} aria-controls={uid}
      aria-activedescendant={open && active >= 0 ? `${uid}-${active}` : undefined}
      onFocus={() => { setFocused(true); setDismissed(false); }} onBlur={() => setFocused(false)}
      onChange={e => { onChange(e.target.value); setActive(-1); setDismissed(false); }}
      onKeyDown={e => {
        if (e.key === "Escape" && open) { e.preventDefault(); e.stopPropagation(); setDismissed(true); }
        if (!open) return;
        if (e.key === "ArrowDown" || e.key === "ArrowUp") { e.preventDefault(); setActive(i => (i + (e.key === "ArrowDown" ? 1 : -1) + options.length) % options.length); }
        if (e.key === "Enter" && active >= 0 && options[active]) { e.preventDefault(); select(options[active]!); }
      }} />
    {open && <ul id={uid} role="listbox" aria-label={label} className={styles.options} data-sq="surface">
      {options.map((p,i) => <li id={`${uid}-${i}`} key={p.uuid} role="option" aria-selected={i === active} data-sq="surface"
        onPointerDown={e => e.preventDefault()} onMouseEnter={() => setActive(i)} onClick={() => select(p)}><PersonLabel person={p} /></li>)}
    </ul>}
    {(previous.length > 0 || resolved) && <div className={styles.selected} aria-label="Selected recipients">
      {previous.map((id,i) => <AccountPreview key={id+i} id={id} />)}{resolved && <PersonLabel person={resolved} />}
    </div>}
    {focused && (result.isError || result.data?.contacts_status === "unavailable") && <small role="status">Contacts are unavailable. You can still enter an account ID.</small>}
  </div>;
}

