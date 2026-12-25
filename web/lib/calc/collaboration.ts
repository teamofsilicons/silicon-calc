import { api, seg } from "../client/api";
import type { Account, Role } from "./types";
import type { ItemRef } from "./api";

export interface Person extends Account { trust: number; photo_id: string | null; email?: string }
export type PeoplePage = { items: Person[]; offset: number; total: number; limit: number; contacts_status?: string; resolved?: Person | null };
export const people = (q: string, signal?: AbortSignal, limit = 25) => api.get<PeoplePage>("/v1/people", { query: { q, limit }, signal });
export const contacts = (q: string, offset: number, signal?: AbortSignal, limit = 25) => api.get<PeoplePage>("/v1/contacts", { query: { q, offset, limit }, signal });
export const saveContact = (id: string, name: string, trust: number) => api.post<Person>("/v1/contacts", { id, name, trust });
export const portrait = (person: Account & { photo_id?: string | null }) => person.photo_id ? `/api/v1/contacts/photos/${seg(person.photo_id)}` : person.pfp_url || undefined;

export type Capabilities = { owner: boolean; admin: boolean; team_structure: boolean; team_members: boolean; team_admins: string[] };
export type Org = { org_id: string; name: string; capabilities: Capabilities };
export type Target = { type: "organization" | "team"; id: string; org_id: string; name: string };
export type OrgContext = { account_uuid: string; organizations: Org[]; groups: string[]; share_targets: Target[] };
export type OrgDetail = { org: { name: string; org_id: string }; capabilities: Capabilities; teams: { id: string; name: string; members: string[]; admins: string[] }[]; members: Account[] };
export const organizations = (signal?: AbortSignal) => api.get<OrgContext>("/v1/organizations", { signal });
export const organization = (org: string, signal?: AbortSignal) => api.get<OrgDetail>(`/v1/organizations/${seg(org)}`, { signal });
export const orgAction = (org: string, body: Record<string, unknown>, key: string) => api.post<OrgDetail>(`/v1/organizations/${seg(org)}/actions`, body, { idempotencyKey: key });
export type GrantRole = Exclude<Role, "owner">;
export type GroupGrant = { principal: string; name: string; role: GrantRole };
const grants = (item: ItemRef) => `/v1/${item.kind}s/${seg(item.id)}/group-shares`;
export const groupShares = (item: ItemRef, signal?: AbortSignal) => api.get<{items: GroupGrant[]}>(grants(item), { signal });
export const shareGroup = (item: ItemRef, principal: string, role: GrantRole) => api.put(grants(item), { principal, role });
export const removeGroup = (item: ItemRef, principal: string) => api.delete(grants(item), { query: { principal } });
