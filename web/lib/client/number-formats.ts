"use client";

import { useQuery, useQueryClient } from "@tanstack/react-query";
import { api } from "./api";

export interface SavedNumberFormat { id: string; name: string; code: string }
interface Library { formats: SavedNumberFormat[] }

export function useSavedNumberFormats(account: string | null) {
  const client = useQueryClient();
  const queryKey = ["saved-number-formats", account];
  const query = useQuery({ queryKey, enabled: !!account, queryFn: ({ signal }) => api.get<Library>("/v1/me/formats", { signal }) });
  const save = async (format: { id?: string; name: string; code: string }) => {
    const { id, ...body } = format;
    const saved = id
      ? await api.put<SavedNumberFormat>(`/v1/me/formats/${encodeURIComponent(id)}`, body)
      : await api.post<SavedNumberFormat>("/v1/me/formats", body);
    await client.cancelQueries({ queryKey });
    client.setQueryData<Library>(queryKey, previous => ({ formats: [...(previous?.formats ?? []).filter(item => item.id !== saved.id), saved].sort((a, b) => a.name.localeCompare(b.name)) }));
    void client.invalidateQueries({ queryKey });
    return saved;
  };
  const remove = async (id: string) => {
    await api.delete(`/v1/me/formats/${encodeURIComponent(id)}`);
    await client.cancelQueries({ queryKey });
    client.setQueryData<Library>(queryKey, previous => ({ formats: (previous?.formats ?? []).filter(item => item.id !== id) }));
    void client.invalidateQueries({ queryKey });
  };
  return { ...query, formats: query.data?.formats ?? [], save, remove };
}
