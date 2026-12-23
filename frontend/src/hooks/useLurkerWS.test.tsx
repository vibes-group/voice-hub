// @vitest-environment jsdom
import { act } from 'react';
import { createRoot, type Root } from 'react-dom/client';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { ChatOnlyHandlers } from '../sfu/chat-client';
import { useLurkerWS } from './useLurkerWS';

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

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal('IS_REACT_ACT_ENVIRONMENT', true);
  connections.length = 0;
  root = createRoot(document.createElement('div'));
  act(() => root.render(<Lurker />));
});

afterEach(() => {
  act(() => root.unmount());
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe('useLurkerWS', () => {
  it('reconnects after the server closes, once per close', () => {
    connections.at(-1)?.onClose?.();
    expect(connections).toHaveLength(1);
    vi.advanceTimersByTime(60_000);
    expect(connections).toHaveLength(2);
  });
});
