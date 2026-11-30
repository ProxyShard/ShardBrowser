import { epochForWrite, spaceEpoch, withEpoch } from "../api/edition.ts";

type QueuedWrite = (epoch: number | undefined) => Promise<unknown>;

/// A store's backend writes, sent in order once `ready` (the first read) settled.
/// A failed one is reported, and the store reads the backend again once the queue is
/// empty; so it does after a read that came back while a change still waited here.
/// Each carries the space it was made in, so one sent after a switch is refused there.
export function writeQueue(ready: Promise<unknown>, report: (e: unknown) => void, reread: (epoch?: number) => Promise<void>) {
  let tail: Promise<void> = ready.then(() => {}, () => {});
  let waiting = 0;
  let again = false;
  let confirmedRefresh: { epoch: number | undefined } | null = null;
  const enqueue = (call: QueuedWrite, asked: number | undefined, reportFailure: boolean) => {
    waiting++;
    let epoch = asked;
    const operation = tail.then(() => {
      epoch ??= spaceEpoch();
      return withEpoch(epoch, () => call(epoch));
    });
    tail = operation
      .then(() => {}, (e) => {
        if (reportFailure) { again = true; report(e); }
      })
      .then(async () => {
        if (!reportFailure && epoch === spaceEpoch()) confirmedRefresh = { epoch };
        waiting--;
        if (waiting > 0) return;
        const refresh = confirmedRefresh;
        confirmedRefresh = null;
        const unscoped = again;
        again = false;
        if (unscoped) await reread().catch(() => {});
        else if (refresh && refresh.epoch === spaceEpoch()) await reread(refresh.epoch).catch(() => {});
      });
    return { operation, settled: tail };
  };
  /** Queues `call`; the store reports a failure and this still resolves. */
  const write = (call: () => Promise<unknown>): Promise<void> => enqueue(call, spaceEpoch(), true).settled;
  /** The caller handles a failure. Related calls can re-pin the captured epoch after awaiting. */
  const confirmed = (call: QueuedWrite): Promise<void> => {
    const { operation, settled } = enqueue(call, epochForWrite(), false);
    return settled.then(async () => { await operation; });
  };
  /** The store just showed a read: the changes still waiting are not in it. */
  const shown = () => { if (waiting > 0) again = true; };
  return Object.assign(write, { confirmed, shown });
}
