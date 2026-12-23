// A client (one browser) is listed once however many tabs it has open. Its call
// wins over its chat-only tabs; of the same kind the latest one does.
export function onePerClient<T extends { id: string; clientId?: string; chatOnly?: boolean }>(
  peers: T[],
): T[] {
  const shown = new Map<string, T>();
  for (const p of peers) {
    const key = p.clientId ?? p.id;
    const current = shown.get(key);
    if (!current || current.chatOnly || !p.chatOnly) shown.set(key, p);
  }
  return [...shown.values()];
}
