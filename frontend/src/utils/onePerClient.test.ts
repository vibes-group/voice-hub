import { describe, expect, it } from 'vitest';
import { onePerClient } from './onePerClient';

const ids = (...peers: { id: string; clientId?: string; chatOnly?: boolean }[]) =>
  onePerClient(peers).map((p) => p.id);

describe('onePerClient', () => {
  const call = { id: 'call', clientId: 'c' };
  const chat = { id: 'chat', clientId: 'c', chatOnly: true };

  it('prefers the call whichever tab came first', () => {
    expect(ids(call, chat)).toEqual(['call']);
    expect(ids(chat, call)).toEqual(['call']);
  });

  it('keeps one of several chat tabs, and peers without a client id', () => {
    expect(ids(chat, { ...chat, id: 'chat2' })).toEqual(['chat2']);
    expect(ids({ id: 'a' }, { id: 'b' })).toEqual(['a', 'b']);
  });
});
