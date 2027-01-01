// The permissions of a direct session, in the words of the pairing page, and
// which of them each panel needs.

export const READ = 'orchestration:read';
export const OPERATE = 'orchestration:operate';
/** Globe's own. The computer names it among its features and not its permissions. */
export const WORKFLOWS = 'workflows:read';
export const APPS = 'mcp-apps:operate';
/** Not a permission. It marks a guest's session, which only reads chats. */
export const GUEST = 'guest';
/**
 * Not a permission either. A guest who came by a suggestion link, on a computer
 * that offers it, may queue messages for the owner to review. Off otherwise.
 */
export const SUGGEST = 'guest-proposals';

export type Choice = { id: string; label: string; detail: string; permissions: readonly string[] };

/** Reading chats is always part of it. Each of these is off until turned on. */
export const CHOICES: readonly Choice[] = [
  {
    id: 'operate',
    label: 'Send and approve',
    detail: 'Start threads, send messages, answer agents and change automations and tools',
    permissions: [OPERATE],
  },
  { id: 'files', label: 'Read files', detail: 'Browse the project and its changes', permissions: ['filesystem:read'] },
  {
    id: 'edit',
    label: 'Edit files',
    detail: 'Save changes to files in the project',
    permissions: ['filesystem:read', 'filesystem:write'],
  },
  {
    id: 'git',
    label: 'Stage and commit',
    detail: 'Change the project’s Git index and history',
    permissions: ['source-control:write'],
  },
  {
    id: 'terminal',
    label: 'Use the terminal',
    detail: 'Run any command as you on that computer',
    permissions: ['terminal:read', 'terminal:operate'],
  },
  {
    id: 'apps',
    label: 'Use interactive MCP apps',
    detail: 'Also turns on Send and approve. Tools can change data outside this project.',
    permissions: [OPERATE, APPS],
  },
  {
    id: 'workflows',
    label: 'Use workflows',
    detail: 'See the project’s workflows. With “Send and approve”, also run and change them',
    permissions: [WORKFLOWS],
  },
];

/** What to ask for. Nothing that wasn't chosen is in it. */
export function requested(chosen: ReadonlySet<string>): string[] {
  const all = CHOICES.filter(({ id }) => chosen.has(id)).flatMap(({ permissions }) => permissions);
  // The computer drops workflows from a session that sends, unless this is named too.
  const both = all.includes(OPERATE) && all.includes(WORKFLOWS);
  return [...new Set([READ, ...all, ...(both ? ['workflows:operate'] : [])])];
}

/** What the session can do, for the page of the connected computer. */
export function granted(permissions: readonly string[]): string {
  const held = CHOICES.filter((choice) => choice.permissions.every((one) => permissions.includes(one)));
  if (permissions.includes(GUEST)) {
    return permissions.includes(SUGGEST) ? 'Read chats and suggest messages, as a guest' : 'Read chats, as a guest';
  }
  return ['Read chats', ...held.map(({ label }) => label)].join(', ');
}

export type PanelId = 'terminal' | 'repository' | 'automation' | 'mcp';

const PANELS: readonly { id: PanelId; label: string; open(has: (one: string) => boolean): boolean }[] = [
  { id: 'terminal', label: 'Terminal', open: (has) => has('terminal:read') && has('terminal:operate') },
  {
    id: 'repository',
    label: 'Repository',
    open: (has) => has('filesystem:read') || has('source-control:write'),
  },
  { id: 'automation', label: 'Automation', open: (has) => has(READ) && !has(GUEST) },
  { id: 'mcp', label: 'MCP apps', open: (has) => has(OPERATE) && has(APPS) && !has(GUEST) },
];

/** The panels that this session has any use for. */
export const panelsFor = (permissions: readonly string[]) =>
  permissions.includes(GUEST) ? [] : PANELS.filter(({ open }) => open((one) => permissions.includes(one)));
