/** A connection can reopen. Each open requires a new protocol handshake. */
export interface TransportEvents {
  open(token?: Uint8Array): void;
  frame(bytes: Uint8Array): void;
  closed(message: string, retrying: boolean): void;
}

export interface Transport {
  send(bytes: Uint8Array): boolean;
  close(): void;
}
