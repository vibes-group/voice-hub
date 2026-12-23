// Signaling protocol types — TS mirror of backend/src/sfu/protocol.rs.
// The backend is the source of truth. Field renames there break the golden-JSON
// fixtures (backend/src/sfu/testdata/*.json), which the Vitest suite reads.
//
// Wire format: { "event": "<name>", "data": <payload> }
//
// For offer/answer/candidate the data fields are browser-native types:
//   offer/answer  → RTCSessionDescriptionInit  (W3C spec)
//   candidate     → RTCIceCandidateInit         (W3C spec)
// No custom mirrors needed for those.

// Shared

/**
 * The RTCPeerConnection an offer / answer / candidate targets. Required on
 * every signaling message — a missing value is a wire-format bug, not a default.
 *
 *  - audio       → the single audio PC each peer maintains
 *  - screen-pub  → the publisher's screen-share PC (one per active share)
 *  - screen-sub  → a subscriber PC scoped to one publisher (publisherId required)
 */
export type PCKind = 'audio' | 'screen-pub' | 'screen-sub';

/**
 * Wire shape of "offer" / "answer" data: SessionDescription fields hoisted
 * to the top level, plus the PC discriminator. PublisherID is present iff
 * pc='screen-sub'.
 */
export type OfferEnvelope = RTCSessionDescriptionInit & {
  pc: PCKind;
  publisherId?: string;
};

export type AnswerEnvelope = RTCSessionDescriptionInit & {
  pc: PCKind;
  publisherId?: string;
};

export type CandidateEnvelope = RTCIceCandidateInit & {
  pc: PCKind;
  publisherId?: string;
};

/** Canonical peer descriptor, used in welcome / peer-joined / peer-info. */
export type PeerInfo = {
  id: string;
  displayName?: string;
  /**
   * Stable per-install identifier the peer reported in its `hello`. Survives
   * reconnects (unlike `id`, which is regenerated per WS connection). Use
   * this to key per-peer UI prefs (e.g. local volume slider). May be absent
   * for older clients.
   */
  clientId?: string;
  selfMuted?: boolean;
  deafened?: boolean;
  /**
   * True for lurker (chat-only) peers. Lurkers are included in the room
   * roster (welcome.peers, peer-joined, peer-left) and should be rendered
   * visually distinct and sorted below voice peers in the participants list.
   * Absent / false for normal voice peers.
   */
  chatOnly?: boolean;
  /**
   * Server-driven "is currently screen-sharing" flag. Lurkers rely on it
   * entirely; voice peers can use it before the video track has arrived.
   */
  screenSharing?: boolean;
  /**
   * Server-driven flag: true iff the active screen share also carries a
   * system-audio Opus track. Meaningful only when screenSharing=true.
   */
  screenSharingHasAudio?: boolean;
  screenSharingVideoCodec?: ScreenVideoCodec;
};

export type ScreenVideoCodec = 'av1' | 'vp9';

/**
 * Publisher's adaptation mode for a screen share. Picked at start and
 * swappable mid-share via the screen-share-mode-change message.
 *
 *  - sharp  → biases the encoder ('text' contentHint), uses a tighter
 *             bitrate cap, and tells the SFU to drop FPS first when
 *             bandwidth tightens. Floor is the lowest temporal layer.
 *  - motion → biases the encoder ('motion' contentHint), uses the full
 *             bitrate cap, and tells the SFU to tolerate more loss before
 *             dropping FPS. Floor is the middle temporal layer so the
 *             stream never falls below half-FPS.
 */
export type ScreenShareMode = 'sharp' | 'motion';

// Server → Client payloads

/** Data field of the "welcome" message. Sent once, on connect. */
export type WelcomePayload = {
  id: string;
  peers: PeerInfo[];
};

/** Data field of "peer-left". displayName intentionally absent. */
export type PeerLeftPayload = {
  id: string;
};

/**
 * Incoming audio arrives on "slot" m-lines whose msid stream id is `slot`
 * (e.g. "slot-0"). This names the peer whose voice a slot now carries; null
 * means the slot fell silent. Sent before forwarding into a slot starts and
 * after the previous owner's peer-left.
 */
export type AudioSlotsPayload = {
  slots: { slot: string; peerId: string | null }[];
};

/** Data field of "peer-state" — broadcast when a peer's mic/deafen state changes. */
export type PeerStatePayload = {
  id: string;
  selfMuted: boolean;
  deafened: boolean;
};

// Client → Server payloads

/** Data field of "hello" — first message after WS open. */
export type HelloPayload = {
  displayName: string;
  /**
   * Stable per-install identifier generated once on first launch and stored
   * in localStorage. Echoed back by the server in PeerInfo so peers can key
   * per-peer UI prefs by something that survives reconnects.
   */
  clientId: string;
  /**
   * When true, places this connection in lurker (chat-only) mode:
   * - Server includes the lurker in the room roster with PeerInfo.chatOnly=true.
   * - "peer-joined" (chatOnly=true) is broadcast to all peers on connect;
   *   "peer-left" is broadcast to all peers on disconnect.
   * - Lurker is included in welcome.peers for all clients (symmetric visibility).
   * - welcome.peers sent to the lurker includes all current peers (voice + lurker).
   * - Lurker may send "chat-send" and receives all "chat" broadcasts.
   * - Lurker must NOT send offer / answer / candidate / set-state / set-displayname
   *   (server silently drops them).
   * Omit or set false for normal voice-participant behaviour (default).
   */
  chatOnly?: boolean;
};

/** Data field of "set-displayname" — mid-session display name update. */
export type SetDisplayNamePayload = {
  displayName: string;
};

/** Data field of "set-state" — sent when local mic mute or deafen state changes. */
export type SetStatePayload = {
  selfMuted: boolean;
  deafened: boolean;
};

// Text chat

/**
 * Maximum UTF-8 byte length the server accepts for a chat message.
 * Mirror of protocol::CHAT_MAX_BYTES in protocol.rs.
 * Validate with: new TextEncoder().encode(text).length <= CHAT_MAX_BYTES
 */
export const CHAT_MAX_BYTES = 2000;

/** Max attachments per chat message; mirrors protocol::CHAT_MAX_ATTACHMENTS. */
export const CHAT_MAX_ATTACHMENTS = 10;

/**
 * Renders as an inline image preview ('image') or a download card ('file').
 * A playable video is a 'file' with a video/* mime, rendered as an inline player.
 */
export type AttachmentKind = 'image' | 'file';

/**
 * Lightweight metadata for one chat attachment. The bytes travel over HTTP
 * (upload/download endpoints, keyed by uploadId), never over the WS. Mirrors
 * protocol::Attachment in the backend.
 *
 * width/height/blurThumb are image/video-only hints: dimensions reserve layout
 * space without a reflow, blurThumb is a tiny base64 JPEG data URL placeholder
 * shown until the full media resolves.
 */
export type Attachment = {
  uploadId: string;
  kind: AttachmentKind;
  name: string;
  mime: string;
  size: number;
  width?: number;
  height?: number;
  blurThumb?: string;
};

/**
 * Data field of "chat-send" (C→S).
 *
 * Rejected by server if: peer has not sent "hello" yet; text is empty after
 * trim AND there are no attachments; text UTF-8 byte length exceeds
 * CHAT_MAX_BYTES; more than CHAT_MAX_ATTACHMENTS attachments; any attachment
 * references an upload not live in this room.
 *
 * clientMsgId is a client-generated dedup key (UUIDv4 recommended). Echoed
 * back in the ChatPayload broadcast so the sender can reconcile its optimistic
 * local entry with the canonical server-assigned id and ts.
 */
export type ChatSendPayload = {
  text: string;
  clientMsgId: string;
  attachments?: Attachment[];
};

/**
 * Data field of "chat" (S→C). Broadcast to all peers including the sender.
 *
 * id — ULID assigned by the server; lexicographically sortable by creation
 *      time. Use as the stable local key for persisted chat history.
 * from — peer id of the sender (matches PeerInfo.id).
 * ts — server Unix timestamp in milliseconds; use for display only. Redundant
 *      with the timestamp in `id` but avoids parsing the ULID in JS.
 * clientMsgId — echoed from ChatSendPayload; present on all broadcasts.
 *               Sender uses it to find and replace its optimistic local entry.
 *               Other peers may ignore it.
 * senderName — display name of the sender at broadcast time, set by the server
 *              from the sender's hello'd displayName. Present when non-empty.
 *              Use this when the participants map lookup on `from` misses —
 *              two cases: (1) sender is a lurker (chat-only peer, never in
 *              participants map); (2) sender left before the message is rendered.
 *              Prefer this over a stale participants-map entry when both exist.
 * senderClientId — stable client id from the sender's hello; tells own messages
 *                  even when `from` is a connection that has since closed.
 */
export type ChatPayload = {
  id: string;
  from: string;
  text: string;
  ts: number;
  clientMsgId?: string;
  senderName?: string;
  senderClientId?: string;
  attachments?: Attachment[];
};

/**
 * Data field of "chat-delete" (C→S). Retracts a message by its ULID. The server
 * does not track authorship, so clients gate the affordance to own messages.
 */
export type ChatDeletePayload = {
  id: string;
};

/**
 * Data field of "chat-deleted" (S→C). Broadcast to all peers including the
 * requester; a peer that never had the id treats it as a no-op.
 */
export type ChatDeletedPayload = {
  id: string;
};

// Screen share — mirror of protocol.rs Screen* types.
// See backend file for the lifecycle / state-machine notes; this file only
// names the wire shapes.

export type ScreenShareReason = 'not-found' | 'invalid-token' | 'already-publishing' | 'internal';

export type ScreenShareStartPayload = {
  sdp: string;
  hasSystemAudio: boolean;
  mode?: ScreenShareMode;
};

/** C→S — swap the active mode on a live share without renegotiating. */
export type ScreenShareModeChangePayload = {
  mode: ScreenShareMode;
};

/** S→all — broadcast after a successful mode change. */
export type ScreenShareModeChangedPayload = {
  publisherId: string;
  mode: ScreenShareMode;
};

/** Server-issued ack carrying the resume token. Delivered BEFORE the matching answer. */
export type ScreenShareStartedPayload = {
  sessionToken: string;
};

export type ScreenShareResumePayload = {
  sessionToken: string;
};

export type ScreenShareAvailablePayload = {
  publisherId: string;
  hasSystemAudio: boolean;
  videoCodec?: ScreenVideoCodec;
  mode?: ScreenShareMode;
};

export type ScreenShareEndedPayload = {
  publisherId: string;
};

export type ScreenShareErrorPayload = {
  publisherId?: string;
  reason: ScreenShareReason;
};

export type ScreenShareSubscribePayload = {
  publisherId: string;
  preferredTemporalLayer: number;
};

export type ScreenShareUnsubscribePayload = {
  publisherId: string;
};

export type ScreenShareEncodeLayersPayload = {
  layers: number[];
};

export type PingPayload = {
  from: string;
  fromName: string;
};

// Discriminated union — all server→client variants

// Close code: another tab of this browser took the call over. Reconnecting would
// evict that tab right back; see backend/src/sfu/mod.rs.
export const CLOSE_REPLACED = 4000;

export type ServerMessage =
  | { event: 'welcome'; data: WelcomePayload }
  | { event: 'peer-joined'; data: PeerInfo }
  | { event: 'peer-left'; data: PeerLeftPayload }
  | { event: 'audio-slots'; data: AudioSlotsPayload }
  | { event: 'peer-info'; data: PeerInfo }
  | { event: 'peer-state'; data: PeerStatePayload }
  | { event: 'chat'; data: ChatPayload }
  | { event: 'chat-deleted'; data: ChatDeletedPayload }
  | { event: 'ping'; data: PingPayload }
  | { event: 'offer'; data: OfferEnvelope }
  // The SFU answers the publisher's screen-pub offer — that arrives here as
  // 'answer'. (Audio uses the inverse direction; SFU offers, peer answers.)
  | { event: 'answer'; data: AnswerEnvelope }
  | { event: 'candidate'; data: CandidateEnvelope }
  | { event: 'screen-share-started'; data: ScreenShareStartedPayload }
  | { event: 'screen-share-available'; data: ScreenShareAvailablePayload }
  | { event: 'screen-share-ended'; data: ScreenShareEndedPayload }
  | { event: 'screen-share-error'; data: ScreenShareErrorPayload }
  | { event: 'screen-share-encode-pause'; data: ScreenShareEncodeLayersPayload }
  | { event: 'screen-share-encode-resume'; data: ScreenShareEncodeLayersPayload }
  | { event: 'screen-share-mode-changed'; data: ScreenShareModeChangedPayload };

// All client→server variants; typed `send` in client.ts checks against it.

export type ClientMessage =
  | { event: 'hello'; data: HelloPayload }
  /**
   * Client-initiated offer. Used only for screen-share ICE restart on resume
   * (pc='screen-pub'). Audio uses the SFU-as-offerer path; clients never send
   * 'offer' for audio.
   */
  | { event: 'offer'; data: OfferEnvelope }
  | { event: 'answer'; data: AnswerEnvelope }
  | { event: 'candidate'; data: CandidateEnvelope }
  | { event: 'set-displayname'; data: SetDisplayNamePayload }
  | { event: 'set-state'; data: SetStatePayload }
  | { event: 'chat-send'; data: ChatSendPayload }
  | { event: 'chat-delete'; data: ChatDeletePayload }
  | { event: 'ping'; data: { to: string } }
  /** Asks the server for a fresh offer after a publisher-side track change. */
  | { event: 'renegotiate'; data?: undefined }
  | { event: 'screen-share-start'; data: ScreenShareStartPayload }
  | { event: 'screen-share-stop'; data: Record<string, never> }
  | { event: 'screen-share-resume'; data: ScreenShareResumePayload }
  | { event: 'screen-share-subscribe'; data: ScreenShareSubscribePayload }
  | { event: 'screen-share-unsubscribe'; data: ScreenShareUnsubscribePayload }
  | { event: 'screen-share-mode-change'; data: ScreenShareModeChangePayload };

// Runtime guard — parses raw WS text into a typed ServerMessage

function isPCKind(v: unknown): v is PCKind {
  return v === 'audio' || v === 'screen-pub' || v === 'screen-sub';
}

export function isScreenVideoCodec(v: unknown): v is ScreenVideoCodec {
  return v === 'av1' || v === 'vp9';
}

export function isScreenShareMode(v: unknown): v is ScreenShareMode {
  return v === 'sharp' || v === 'motion';
}

function isValidAttachment(v: unknown): v is Attachment {
  if (typeof v !== 'object' || v === null) return false;
  const a = v as Record<string, unknown>;
  return (
    typeof a.uploadId === 'string' &&
    (a.kind === 'image' || a.kind === 'file') &&
    typeof a.name === 'string' &&
    typeof a.mime === 'string' &&
    typeof a.size === 'number'
  );
}

type Fields = Record<string, unknown>;

const hasId = (d: Fields) => typeof d.id === 'string';
const isSessionDescription = (d: Fields) =>
  typeof d.type === 'string' && typeof d.sdp === 'string' && isPCKind(d.pc);
const hasLayers = (d: Fields) => Array.isArray(d.layers);

// Checks the required payload fields of every known server event.
const VALID_PAYLOAD: Record<ServerMessage['event'], (d: Fields) => boolean> = {
  welcome: (d) => hasId(d) && Array.isArray(d.peers),
  'peer-joined': hasId,
  'peer-info': hasId,
  'peer-left': hasId,
  'peer-state': (d) =>
    hasId(d) && typeof d.selfMuted === 'boolean' && typeof d.deafened === 'boolean',
  'audio-slots': (d) =>
    Array.isArray(d.slots) &&
    d.slots.every(
      (s: { slot?: unknown; peerId?: unknown } | null) =>
        typeof s?.slot === 'string' && (s.peerId === null || typeof s.peerId === 'string'),
    ),
  offer: isSessionDescription,
  answer: isSessionDescription,
  candidate: (d) => typeof d.candidate === 'string' && isPCKind(d.pc),
  'screen-share-started': (d) => typeof d.sessionToken === 'string',
  'screen-share-available': (d) =>
    typeof d.publisherId === 'string' &&
    typeof d.hasSystemAudio === 'boolean' &&
    (!('videoCodec' in d) || isScreenVideoCodec(d.videoCodec)) &&
    (!('mode' in d) || isScreenShareMode(d.mode)),
  'screen-share-mode-changed': (d) =>
    typeof d.publisherId === 'string' && isScreenShareMode(d.mode),
  'screen-share-ended': (d) => typeof d.publisherId === 'string',
  'screen-share-error': (d) => typeof d.reason === 'string',
  'screen-share-encode-pause': hasLayers,
  'screen-share-encode-resume': hasLayers,
  chat: (d) =>
    typeof d.id === 'string' &&
    typeof d.from === 'string' &&
    typeof d.text === 'string' &&
    typeof d.ts === 'number' &&
    (d.attachments === undefined ||
      (Array.isArray(d.attachments) && d.attachments.every(isValidAttachment))),
  'chat-deleted': hasId,
  ping: (d) => typeof d.from === 'string' && typeof d.fromName === 'string',
};

/**
 * Parses a raw WebSocket message into a typed ServerMessage. Returns null and
 * warns on malformed JSON, a missing event, an unknown event (the protocol may
 * grow) or a payload without its required fields.
 */
export function parseServerMessage(raw: string): ServerMessage | null {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    console.warn('[protocol] failed to JSON.parse message:', raw);
    return null;
  }

  const { event, data } = (parsed ?? {}) as { event?: unknown; data?: unknown };
  if (typeof event !== 'string') {
    console.warn("[protocol] message missing string 'event':", parsed);
    return null;
  }
  if (!Object.prototype.hasOwnProperty.call(VALID_PAYLOAD, event)) {
    console.warn('[protocol] unknown server event:', event);
    return null;
  }
  const valid = VALID_PAYLOAD[event as ServerMessage['event']];
  if (typeof data !== 'object' || data === null || !valid(data as Fields)) {
    console.warn("[protocol] malformed '%s' payload:", event, data);
    return null;
  }
  return { event, data } as ServerMessage;
}
