// The message boards of one computer, and the places on them that are open.
// The computer works out what waits and what counts. This only keeps it.

import type { Board, HostMessage, Post } from './protocol.ts';

export type BoardPush = Extract<HostMessage, { type: 'boards' | 'put_board' | 'remove_board' }>;
export type PostPush = Extract<HostMessage, { type: 'posts' | 'put_post' }>;

export type BoardList = {
  /** What agents call the user there. Missing until somebody was asked. */
  username?: string;
  boards: Board[];
};

/** The posts of `#main-chat` or of one task, oldest first. */
export type Posts = { posts: Post[]; earlier: boolean };

export const NO_POSTS: Posts = { posts: [], earlier: false };

/** Names one place on a board. `task` is missing for `#main-chat`. */
export const placeKey = (space: string, task?: number) => `${space}#${task ?? 'main'}`;

export function applyBoardPush(list: BoardList | null, push: BoardPush): BoardList | null {
  if (push.type === 'boards') {
    const { username, boards } = push;
    return { ...(username !== undefined && { username }), boards };
  }
  if (!list) return null;
  if (push.type === 'remove_board') {
    return { ...list, boards: list.boards.filter(({ space }) => space !== push.space) };
  }
  const { board } = push;
  const known = list.boards.some(({ space }) => space === board.space);
  const boards = known
    ? list.boards.map((one) => (one.space === board.space ? board : one))
    : [...list.boards, board];
  return { ...list, boards };
}

export function applyPostPush(held: Posts, push: PostPush): Posts {
  if (push.type === 'posts') {
    const { posts, earlier } = push;
    // Pages that were loaded before stay, unless something is missing between.
    const first = posts[0]?.id;
    const older = held.posts.filter((post) => first !== undefined && post.id < first);
    const joins = held.posts.some((post) => post.id === first);
    return earlier && joins && older.length > 0
      ? { posts: [...older, ...posts], earlier: held.earlier }
      : { posts, earlier };
  }
  const { post } = push;
  if (held.posts.some(({ id }) => id === post.id)) {
    return { ...held, posts: held.posts.map((one) => (one.id === post.id ? post : one)) };
  }
  // One from before the first page comes with its own page.
  if (held.earlier && post.id < (held.posts[0]?.id ?? 0)) return held;
  const at = held.posts.findLastIndex(({ id }) => id < post.id) + 1;
  return { ...held, posts: [...held.posts.slice(0, at), post, ...held.posts.slice(at)] };
}

/** Puts a page before the post that it was asked for with. */
export function prependPosts(held: Posts, before: number, page: Posts): Posts {
  if (held.posts[0]?.id !== before) return held;
  return { posts: [...page.posts.filter(({ id }) => id < before), ...held.posts], earlier: page.earlier };
}
