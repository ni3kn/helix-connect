/** Buffers terminal input until the backend session id is known. */
export function createInputGate(send: (id: number, data: string) => void) {
  let id: number | null = null;
  let closed = false;
  let queue: string[] = [];
  return {
    push(data: string) {
      if (closed) return;
      if (id === null) queue.push(data);
      else send(id, data);
    },
    open(sessionId: number) {
      if (closed) return;
      id = sessionId;
      if (queue.length) send(id, queue.join(""));
      queue = [];
    },
    close() {
      closed = true;
      id = null;
      queue = [];
    },
  };
}
