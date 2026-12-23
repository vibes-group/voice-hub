// @vitest-environment jsdom
import 'fake-indexeddb/auto';
import { beforeEach, expect, it, vi } from 'vitest';
import { useStore, type ChatMessage } from '../store/useStore';
import { syncChat } from './chat-retry';
import { deleteFromChatHistory, saveChatHistory } from './storage';

const sent: ChatMessage = {
  id: '01B',
  clientMsgId: 'x',
  from: 'p',
  text: 'hi',
  ts: Date.now(),
  senderClientId: 'me',
};

beforeEach(async () => {
  await deleteFromChatHistory('r', sent.id);
  useStore.setState({
    roomSlug: 'r' as never,
    chatByRoom: { r: [{ ...sent, id: 'x', pending: true }] },
  });
});

it('retries a pending message', async () => {
  const send = vi.fn();
  await syncChat('r', 'me', () => send);
  expect(send).toHaveBeenCalledWith(expect.objectContaining({ clientMsgId: 'x' }));
});

it('does not retry what another tab has seen delivered', async () => {
  await saveChatHistory('r', [sent]);
  const send = vi.fn();
  await syncChat('r', 'me', () => send);
  expect(send).not.toHaveBeenCalled();
  expect(useStore.getState().chatByRoom.r).toEqual([sent]);
});

it('leaves the retry to the next connection if this one is gone by then', async () => {
  await expect(syncChat('r', 'me', () => undefined)).resolves.toBeUndefined();
  expect(useStore.getState().chatByRoom.r[0].pending).toBe(true);
});
