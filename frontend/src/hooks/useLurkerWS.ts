import { useRef, useEffect, useCallback } from 'react';
import { createChatClient, type ChatOnlyClient } from '../sfu/client';
import { buildWsUrl } from '../config';
import { loadOrCreateClientId } from '../utils/storage';
import { CLOSE_IN_CALL, CLOSE_REPLACED } from '../sfu/protocol';
import type {
  ChatPayload,
  ChatDeletedPayload,
  ChatSendPayload,
  PingPayload,
} from '../sfu/protocol';
import { useStore } from '../store/useStore';
import { retryPendingChats } from '../utils/chat-retry';
import { upsertRemotePeer } from './sfu-handlers';

const RETRY_MS = 2000;
const IN_CALL_RETRY_MS = 5000;
const IN_CALL_TEXT = 'Вы уже в звонке в другой вкладке.';
export const CALL_MOVED_TEXT = 'Звонок перенесён в другую вкладку.';

type UseLurkerWSDeps = {
  displayName: string;
  // Same handlers as the voice WS.
  onChat: (data: ChatPayload) => void;
  onChatDeleted: (data: ChatDeletedPayload) => void;
  onPing: (data: PingPayload) => void;
  // True while the voice WS is joining/joined; the lurker WS stays closed then.
  voiceActive: boolean;
};

type UseLurkerWSReturn = {
  // No-ops (sendChatDelete → false) when not connected.
  sendChat: (payload: ChatSendPayload) => void;
  sendChatDelete: (id: string) => boolean;
  sendPing: (targetId: string) => void;
};

// Chat-only WS for when the user isn't in voice, so chat and the roster stay
// live. Never open at the same time as the voice WS.
export function useLurkerWS({
  displayName,
  onChat,
  onChatDeleted,
  onPing,
  voiceActive,
}: UseLurkerWSDeps): UseLurkerWSReturn {
  const roomSlug = useStore((s) => s.roomSlug);
  const roomSlugRef = useRef(roomSlug);
  useEffect(() => {
    roomSlugRef.current = roomSlug;
  }, [roomSlug]);

  const clientRef = useRef<ChatOnlyClient | null>(null);
  const clientIdRef = useRef(loadOrCreateClientId());
  const reconnectTimerRef = useRef<number | null>(null);
  // Why the server closed the last connection, until the next welcome.
  const closeCodeRef = useRef<number | null>(null);
  // False while voiceActive=true; prevents reconnect from racing a voice-WS handshake.
  const wantOpenRef = useRef(false);
  const latestRef = useRef({ displayName, onChat, onChatDeleted, onPing });
  useEffect(() => {
    latestRef.current = { displayName, onChat, onChatDeleted, onPing };
  });

  // Stable ref so scheduleReconnect can call open() without being listed as a
  // dep of open's useCallback (which would create a circular dep chain).
  const openRef = useRef<() => void>(() => undefined);

  const scheduleReconnect = useCallback((delay = RETRY_MS): void => {
    if (!wantOpenRef.current) return;
    if (reconnectTimerRef.current !== null) return;
    reconnectTimerRef.current = window.setTimeout(() => {
      reconnectTimerRef.current = null;
      // Another tab holds the session. From the background we would steal it
      // back from the tab in use, so wait for focus instead.
      const displaced = [CLOSE_REPLACED, CLOSE_IN_CALL].includes(closeCodeRef.current ?? 0);
      if (displaced && !document.hasFocus()) return;
      if (wantOpenRef.current) openRef.current();
    }, delay);
  }, []);

  const open = useCallback((): void => {
    if (clientRef.current) return;

    const client = createChatClient({
      onWelcome: ({ id, peers }) => {
        // Welcome is authoritative — drop any stale roster entries from the
        // previous connection (incl. our own with the old peer id).
        useStore.getState().clearParticipants();
        // The tab that was live meanwhile saved messages this one missed.
        if (closeCodeRef.current !== null) useStore.getState().loadChatRoom(roomSlugRef.current);
        closeCodeRef.current = null;
        // This tab is live again, so a notice about the other one is stale.
        if ([IN_CALL_TEXT, CALL_MOVED_TEXT].includes(useStore.getState().statusText)) {
          useStore.getState().setStatus('Готово');
        }
        useStore.getState().upsertParticipant({
          id,
          display: latestRef.current.displayName,
          isSelf: true,
          clientId: clientIdRef.current,
          chatOnly: true,
        });
        for (const p of peers) upsertRemotePeer(p);
        retryPendingChats(clientRef.current?.sendChat, clientIdRef.current);
      },
      onPeerJoined: (p) => upsertRemotePeer(p),
      onPeerLeft: ({ id }) => {
        useStore.getState().removeParticipant(id);
      },
      onChat: (data) => latestRef.current.onChat(data),
      onChatDeleted: (data) => latestRef.current.onChatDeleted(data),
      onPing: (data) => latestRef.current.onPing(data),
      onClose: (code) => {
        // Server-initiated close (not from our disconnect()). Schedule a
        // reconnect without clearing the roster — the participant list stays
        // visible during the 2-second gap so the UI doesn't flash empty.
        // The next welcome will clear and repopulate authoritatively.
        clientRef.current = null;
        // The first refusal may only be our own call still being torn down.
        const inCall = code === CLOSE_IN_CALL && closeCodeRef.current === CLOSE_IN_CALL;
        closeCodeRef.current = code;
        if (inCall) {
          const s = useStore.getState();
          // Without the self entry the composer is off: chat would go nowhere.
          s.clearParticipants();
          if (s.statusState !== 'err' && s.statusText !== CALL_MOVED_TEXT)
            s.setStatus(IN_CALL_TEXT);
        }
        scheduleReconnect(inCall ? IN_CALL_RETRY_MS : RETRY_MS);
      },
    });

    clientRef.current = client;
    void client
      .connect({
        wsUrl: buildWsUrl(roomSlugRef.current),
        displayName: latestRef.current.displayName,
        clientId: clientIdRef.current,
      })
      .catch(() => {
        // connect() rejected before welcome arrived; onClose may have run first.
        if (clientRef.current !== client) return;
        clientRef.current = null;
        scheduleReconnect();
      });
  }, [scheduleReconnect]);

  useEffect(() => {
    openRef.current = open;
  }, [open]);

  useEffect(() => {
    const onFocus = () => {
      if (wantOpenRef.current && reconnectTimerRef.current === null) openRef.current();
    };
    window.addEventListener('focus', onFocus);
    return () => window.removeEventListener('focus', onFocus);
  }, []);

  const close = useCallback((): void => {
    if (reconnectTimerRef.current !== null) {
      clearTimeout(reconnectTimerRef.current);
      reconnectTimerRef.current = null;
    }
    clientRef.current?.disconnect();
    clientRef.current = null;
    closeCodeRef.current = null;
  }, []);

  useEffect(() => {
    if (voiceActive) {
      wantOpenRef.current = false;
      close();
    } else {
      wantOpenRef.current = true;
      open();
    }
    return () => {
      wantOpenRef.current = false;
      close();
    };
  }, [voiceActive, roomSlug, open, close]);

  const sendChat = useCallback((payload: ChatSendPayload): void => {
    clientRef.current?.sendChat(payload);
  }, []);

  const sendChatDelete = useCallback(
    (id: string): boolean => clientRef.current?.sendChatDelete(id) ?? false,
    [],
  );

  const sendPing = useCallback((targetId: string): void => {
    clientRef.current?.sendPing(targetId);
  }, []);

  return { sendChat, sendChatDelete, sendPing };
}
