// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ChatOnlyHandlers } from '../sfu/chat-client';
import { CLOSE_IN_CALL, CLOSE_REPLACED } from '../sfu/protocol';
import { useStore } from '../store/useStore';
import { CALL_MOVED_TEXT, useLurkerWS } from './useLurkerWS';

const connections: Partial<ChatOnlyHandlers>[] = [];
vi.mock('../sfu/client', () => ({
  createChatClient: (on: Partial<ChatOnlyHandlers>) => {
    connections.push(on);
    return { connect: () => Promise.resolve(), disconnect: () => undefined };
  },
}));

function Lurker() {
  const noop = () => undefined;
  useLurkerWS({
    displayName: 'a',
    onChat: noop,
    onChatDeleted: noop,
    onPing: noop,
    voiceActive: false,
  });
  return null;
}

let root: Root;
let focused: boolean;
const status = () => useStore.getState().statusText;
const close = (code: number) => connections.at(-1)?.onClose?.(code);
const focus = () => {
  focused = true;
  window.dispatchEvent(new Event('focus'));
};

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  connections.length = 0;
  focused = true;
  vi.spyOn(document, 'hasFocus').mockImplementation(() => focused);
  useStore.getState().setStatus('Готово');
  root = createRoot(document.createElement('div'));
  act(() => root.render(<Lurker />));
});

afterEach(() => {
  act(() => root.unmount());
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('useLurkerWS with several tabs', () => {
  it('reconnects after a plain close, focused or not', () => {
    focused = false;
    close(1006);
    vi.advanceTimersByTime(2000);
    expect(connections).toHaveLength(2);
  });

  it('comes back when replaced from the background by a tab nobody uses', () => {
    close(CLOSE_REPLACED);
    vi.advanceTimersByTime(2000);
    expect(connections).toHaveLength(2);
  });

  it('keeps the notice of a moved call and turns the composer off', () => {
    useStore.getState().setStatus(CALL_MOVED_TEXT);
    useStore.getState().upsertParticipant({ id: 'me', display: 'a', isSelf: true });
    close(CLOSE_IN_CALL);
    vi.advanceTimersByTime(2000);
    close(CLOSE_IN_CALL);
    expect(status()).toBe(CALL_MOVED_TEXT);
    expect(useStore.getState().participants).toEqual({});
  });

  it('does not hide an error behind the notice', () => {
    useStore.getState().setStatus('Нет доступа к микрофону', true);
    close(CLOSE_IN_CALL);
    vi.advanceTimersByTime(2000);
    close(CLOSE_IN_CALL);
    expect(status()).toBe('Нет доступа к микрофону');
  });

  it('leaves the tab that replaced it alone until focused', () => {
    focused = false;
    close(CLOSE_REPLACED);
    vi.advanceTimersByTime(60_000);
    expect(connections).toHaveLength(1);
    focus();
    expect(connections).toHaveLength(2);
  });

  it('explains a call in another tab from the second refusal and recovers', () => {
    close(CLOSE_IN_CALL);
    expect(status()).toBe('Готово');
    vi.advanceTimersByTime(2000);
    close(CLOSE_IN_CALL);
    expect(status()).toBe('Вы уже в звонке в другой вкладке.');
    vi.advanceTimersByTime(5000);
    expect(connections).toHaveLength(3);
    connections.at(-1)?.onWelcome?.({ id: 'me', peers: [] });
    expect(status()).toBe('Готово');
  });

  it('waits for focus when refused in the background', () => {
    focused = false;
    close(CLOSE_IN_CALL);
    vi.advanceTimersByTime(60_000);
    expect(connections).toHaveLength(1);
    focus();
    expect(connections).toHaveLength(2);
  });
});
