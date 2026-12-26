// Plays one recorded exchange through the real client. A host line is
// delivered to the socket. An app line must be what the app sends: by itself
// after a reconnect, or because the test does what a user would.

import assert from 'node:assert/strict';
import type { Organize, PostMark } from '../src/protocol.ts';
import { HOST, URL_, settle, type FakeSocket, type Json, type Line, type Rig } from './support.ts';

export async function replay(rig: Rig, lines: Line[]) {
  const { client } = rig;
  /** Recorded ids, and the ids this run used for them. */
  const ids = new Map<string, string>();
  const used = new Set<Json>();
  const greeted = new Set<FakeSocket>();
  const closers = new Map<string, () => void>();
  const results: unknown[] = [];

  const translate = (value: any): any =>
    typeof value === 'string'
      ? (ids.get(value) ?? value)
      : Array.isArray(value)
        ? value.map(translate)
        : value && typeof value === 'object'
          ? Object.fromEntries(Object.entries(value).map(([k, v]) => [k, translate(v)]))
          : value;

  const unused = () => rig.sockets.flatMap((s) => s.sent).filter((m) => !used.has(m));
  const find = (line: Json) =>
    unused().find(
      (m) =>
        m.op === line.op &&
        (line.op !== 'outcome' || m.of === translate(line.of)) &&
        (line.op !== 'watch_posts' || m.task === line.task),
    );

  function act(line: Json) {
    const { thread } = line;
    switch (line.op) {
      case 'pair':
        return client.pair({ url: URL_, code: line.code, host: HOST, name: line.name });
      case 'watch_threads':
      case 'watch_thread': {
        const close = line.op === 'watch_threads' ? client.openList() : client.openThread(thread);
        return closers.set(rig.socket().last(line.op).id, close);
      }
      case 'watch_boards':
        return client.openList();
      case 'watch_posts':
        return client.openPlace(line.space, line.task);
      case 'load_earlier_posts':
        return client.loadEarlierPosts(line.space, line.task);
      case 'post': {
        const id = translate(line.id);
        if (client.getState().outbox.some((item) => item.id === id)) return client.sendAgain(id);
        return client.sendPost(line.space, line.task, line.text, line.reply);
      }
      case 'react':
      case 'pin_post':
      case 'remove_post': {
        const { id: _, space, ...mark } = line;
        return client.markPost(space, mark as PostMark);
      }
      case 'choose':
        return client.choose(line.space, line.question, line.choice);
      case 'set_username':
        return client.setUsername(line.username);
      case 'unwatch':
        return closers.get(translate(line.watch))!();
      case 'send_prompt': {
        const id = translate(line.id);
        if (client.getState().outbox.some((item) => item.id === id)) return client.sendAgain(id);
        return client.sendPrompt(thread, line.text, line.settings, line.seen);
      }
      case 'start_thread':
        return client.startThread(line.space, line.text, line.settings);
      case 'load_earlier':
        return client.loadEarlier(thread);
      case 'list_models':
        return client.listModels();
      case 'answer':
        return client.answer(thread, line.request, line.answer);
      case 'stop':
        return client.stopTurn(thread, line.turn);
      case 'mark_read':
        return client.markRead(thread);
      case 'resume_queue':
      case 'remove_queued':
      case 'rename':
      case 'set_pinned':
      case 'set_settled':
      case 'set_archived':
      case 'start_fresh': {
        const { id: _, thread: on, ...what } = line;
        return client.organize(on, what as Organize);
      }
      case 'list_changes':
        return client.listChanges(thread);
      case 'read_change':
        return client.readChange(thread, line.change);
      case 'unpair':
        return client.unpair();
      case 'ping':
        return rig.clock.advance(5_000);
      default:
        assert.fail(`the app did not send ${line.op} by itself`);
    }
  }

  client.start();
  for (const [index, { from, message }] of lines.entries()) {
    if (from === 'app') {
      if (!find(message)) results.push(act(message));
      const sent = find(message);
      assert.ok(sent, `the app sent no ${message.op}`);
      used.add(sent);
      const expected = translate(message);
      if (!ids.has(message.id)) {
        expected.id = sent.id;
        ids.set(message.id, sent.id);
      }
      assert.deepStrictEqual(sent, expected);
      continue;
    }
    if (message.type === 'hello') {
      let socket = rig.sockets.at(-1);
      if (socket && greeted.has(socket)) {
        if (!socket.closed) socket.fail();
        rig.clock.advance(250);
        socket = rig.sockets.at(-1);
      }
      // A pairing opens its own connection, so the user has to start it first.
      const next = lines.slice(index).find((line) => line.from === 'app');
      if (next?.message.op === 'pair' && (!socket || socket.closed)) {
        results.push(act(next.message));
      }
      greeted.add(rig.socket());
    }
    rig.socket().receive(translate(message));
    await settle();
  }
  return {
    /** What each user action returned. */
    results: await Promise.all(results),
    /** What the app sent that the exchange doesn't show. */
    extra: unused(),
    id: (recorded: string) => ids.get(recorded) ?? recorded,
  };
}
