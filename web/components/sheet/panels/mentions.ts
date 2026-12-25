"use client";

import { useMemo } from "react";
import { usePeople } from "@/components/people/people";
import { portrait, type Person } from "@/lib/calc/collaboration";
import type { MentionPerson } from "@/components/silicon-ui/mention-input/mention-input";
import type { Account } from "@/lib/calc/types";
import { kindNoun } from "@/lib/format";

const ID = /^(c|si):[a-z0-9][a-z0-9._-]{0,63}$/i;

/** The `@…` being typed at the end of the text, when it reads as an account id. */
export function typedMention(text: string): string | null {
  const match = /(?:^|[\s([{"'])@([^\s@]+)$/.exec(text);
  const id = match?.[1]?.replace(/[.,;:!?)]+$/, "") ?? "";
  return ID.test(id) ? id.toLowerCase() : null;
}

export function personOf(account: Account & Partial<Person>): MentionPerson {
  const name = account.display_name?.trim();
  return { id: account.uuid, name: account.id, role: name && name !== account.id ? `${name} · ${kindNoun(account.kind)}` : kindNoun(account.kind), avatar: portrait(account), trust: account.trust ?? 0 };
}

export function useMentionPeople(known: Account[], term: string | null): MentionPerson[] {
  const result = usePeople(term ?? "", term !== null);
  return useMemo(() => {
    const unique = new Map<string, MentionPerson>();
    for (const account of result.data?.items ?? []) unique.set(account.uuid, personOf(account));
    for (const account of known) if (account?.id && !unique.has(account.uuid)) unique.set(account.uuid, personOf(account));
    return [...unique.values()];
  }, [known, result.data]);
}
