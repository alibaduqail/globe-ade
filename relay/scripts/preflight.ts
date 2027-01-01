// Checks a deploy before it happens: `pnpm run preflight`. It reads
// `wrangler.jsonc`, and the names of the Worker's secrets if it is given them.
// It never sees a secret's value and reaches no account.

import { readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { parseArgs } from 'node:util';
import { unstable_readConfig } from 'wrangler';
import { BINDINGS, isCount, presence, SETTINGS, TEST_ONLY } from '../src/settings.ts';
import { originOf } from './verify.ts';

export type Config = ReturnType<typeof unstable_readConfig>;
export type Region = 'public' | 'fedramp_high';
export type Options = {
  /** The names from `wrangler secret list --format json`, or nothing to skip them. */
  secrets?: string[];
  /** The address that the apps will use. */
  address?: string;
  /** The compliance region the owner means to deploy to. */
  region?: Region;
  /** `CLOUDFLARE_COMPLIANCE_REGION`, which wrangler also reads. */
  regionFromEnv?: string;
};
export type Report = { failures: string[]; warnings: string[]; hosts: string[]; region: string };

/** Variables that may sit in `wrangler.jsonc`. Everything else is a secret. */
const VARS = ['ALLOWED', 'DAY_BYTES', 'DAY_MESSAGES'];
const HOST = /^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z](?:[a-z0-9-]{0,61}[a-z0-9])?$/;
const NAME = /^[A-Za-z_][A-Za-z0-9_]*$/;

/**
 * The names in what `wrangler secret list --format json` printed. Anything
 * else is refused without being repeated, since it may hold a value.
 */
export function secretNames(text: string): string[] | null {
  try {
    const list: unknown = JSON.parse(text);
    if (!Array.isArray(list)) return null;
    const names = list.map((entry) => (entry as { name?: unknown } | null)?.name);
    return names.every((name): name is string => typeof name === 'string' && NAME.test(name)) ? names : null;
  } catch {
    return null;
  }
}

/** The classes that `src/index.ts` exports for Durable Objects. */
function exported(): Set<string> {
  const index = readFileSync(new URL('../src/index.ts', import.meta.url), 'utf8');
  const lists = [...index.matchAll(/^export \{([^}]+)\} from/gm)].map((found) => found[1]!);
  return new Set(lists.flatMap((list) => list.split(',').map((name) => name.trim())));
}

export function preflight(config: Config, options: Options = {}): Report {
  const failures: string[] = [];
  const warnings: string[] = [];

  // Bindings. Each one is there, of the right kind, and made here.
  const objects = new Map(config.durable_objects.bindings.map((binding) => [binding.name, binding]));
  const limits = new Set(config.ratelimits.map(({ name }) => name));
  const classes = exported();
  // What the migrations leave, in order, and whether each class keeps SQLite.
  const stored = new Map<string, boolean>();
  for (const migration of config.migrations) {
    for (const name of migration.new_sqlite_classes ?? []) stored.set(name, true);
    for (const name of migration.new_classes ?? []) stored.set(name, false);
    for (const { from, to } of migration.renamed_classes ?? []) {
      stored.set(to, stored.get(from) ?? false);
      stored.delete(from);
    }
    for (const name of migration.deleted_classes ?? []) stored.delete(name);
  }
  const tags = config.migrations.map(({ tag }) => tag);
  if (new Set(tags).size !== tags.length) failures.push('Two migrations share a tag');
  for (const [name, kind] of Object.entries(BINDINGS)) {
    if (kind === 'durable') {
      const binding = objects.get(name);
      if (!binding) failures.push(`${name} is not bound in durable_objects`);
      else if (binding.script_name) failures.push(`${name} points at another Worker, ${binding.script_name}`);
      else if (!classes.has(binding.class_name)) failures.push(`${name} names ${binding.class_name}, which src/index.ts does not export`);
      else if (stored.get(binding.class_name) !== true) failures.push(`${binding.class_name} has no SQLite migration`);
    } else if (!limits.has(name)) {
      failures.push(`${name} is not bound in ratelimits`);
    }
  }
  const namespaces = config.ratelimits.map(({ namespace_id }) => namespace_id);
  if (new Set(namespaces).size !== namespaces.length) failures.push('Two rate limits share a namespace_id');

  // Nothing about a request may be kept, because its address can hold a device's name.
  if (config.observability?.enabled !== false || config.observability?.logs?.enabled) {
    failures.push('observability must be off');
  }
  if (config.preview_urls !== false) failures.push('preview_urls must be false, or every older version has an address');
  if (config.logpush) failures.push('logpush must be off');
  if (config.tail_consumers?.length || config.streaming_tail_consumers?.length) {
    failures.push('tail consumers would see every request');
  }

  // Variables hold nothing secret and nothing for the tests.
  const vars = Object.keys(config.vars);
  for (const name of vars.filter((name) => !VARS.includes(name))) {
    failures.push(
      (SETTINGS as readonly string[]).includes(name)
        ? `${name} is in vars, where anyone with the repository reads it. Use wrangler secret put`
        : (TEST_ONLY as readonly string[]).includes(name)
          ? `${name} is only for tests`
          : `${name} in vars is not a setting of the relay`,
    );
  }
  for (const name of ['DAY_BYTES', 'DAY_MESSAGES']) {
    const value = config.vars[name];
    if (value !== undefined && !isCount(String(value))) failures.push(`${name} is not a number`);
  }

  // Secrets, by name.
  if (options.secrets) {
    const given = new Set([...options.secrets, ...vars]);
    if (!given.has('ACCOUNT_KEY')) failures.push('ACCOUNT_KEY is not set');
    const found = presence((name) => given.has(name));
    failures.push(...found.problems);
    failures.push(...TEST_ONLY.filter((name) => given.has(name)).map((name) => `${name} is only for tests`));
    const known = [...SETTINGS, ...TEST_ONLY] as readonly string[];
    for (const name of options.secrets.filter((name) => !known.includes(name))) {
      warnings.push(`The secret ${name} is not a setting of the relay.`);
    }
    if (!given.has('ALLOWED')) warnings.push('ALLOWED is not set, so anyone with a GitHub or Apple account can sign in.');
    if (!found.alerts) warnings.push('Alerts to iPhones are not set up.');
  } else {
    warnings.push('Secrets were not checked. Pass --secrets with the output of wrangler secret list --format json.');
  }

  // Addresses. One way to the relay, at the root of a host.
  const routes = [...(config.routes ?? []), ...(config.route ? [config.route] : [])];
  const hosts: string[] = [];
  for (const route of routes) {
    const pattern = typeof route === 'string' ? route : route.pattern;
    const custom = typeof route === 'object' && 'custom_domain' in route && route.custom_domain;
    const host = custom ? pattern : pattern.replace(/\/\*$/, '');
    if ((!custom && !pattern.endsWith('/*')) || !HOST.test(host)) {
      failures.push(
        custom
          ? `The custom domain ${pattern} must be a host name, with no path, port or *`
          : `The route ${pattern} must be HOST/*, so that every path reaches the relay`,
      );
      continue;
    }
    if (!custom) warnings.push(`The route ${pattern} needs a proxied DNS record for ${host}. A custom domain makes one.`);
    hosts.push(host);
  }
  const workersDev = config.workers_dev ?? routes.length === 0;
  if (workersDev && routes.length > 0) {
    failures.push('With a domain of your own, set workers_dev to false. Two addresses give cloud assistants two names');
  }
  if (!workersDev && routes.length === 0) failures.push('The relay has no address: set workers_dev or add a custom domain');
  if (workersDev) hosts.push(`${config.name}.<subdomain>.workers.dev`);

  if (options.address === undefined) {
    warnings.push('The address was not checked. Pass --address with the one the apps will use.');
  } else {
    const origin = originOf(options.address);
    const url = origin ? new URL(origin) : null;
    if (!url || url.protocol !== 'https:' || url.port) {
      failures.push('The address must be https://host, with no port or path');
    } else {
      const dev = new RegExp(`^${config.name}\\.[a-z0-9-]+\\.workers\\.dev$`);
      const here = workersDev ? hosts.slice(0, -1).includes(url.hostname) || dev.test(url.hostname) : hosts.includes(url.hostname);
      if (!here) failures.push(`${url.hostname} is not an address that wrangler.jsonc gives the relay (${hosts.join(', ')})`);
    }
  }

  // Region. Wrangler refuses a deploy whose two settings differ.
  const fromConfig = config.compliance_region;
  const fromEnv = options.regionFromEnv || undefined;
  if (fromConfig && fromEnv && fromConfig !== fromEnv) {
    failures.push(`compliance_region is ${fromConfig} but CLOUDFLARE_COMPLIANCE_REGION is ${fromEnv}`);
  }
  const region = fromEnv ?? fromConfig ?? 'public';
  if (options.region && options.region !== region) {
    failures.push(`The deploy goes to the ${region} compliance region, not ${options.region}`);
  }
  if (config.placement && config.placement.mode !== 'off') {
    warnings.push('placement moves only the Worker. Each account stays in the Durable Object that holds its connections.');
  }
  return { failures, warnings, hosts, region };
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const { values } = parseArgs({
    options: {
      config: { type: 'string', default: fileURLToPath(new URL('../wrangler.jsonc', import.meta.url)) },
      secrets: { type: 'string' },
      address: { type: 'string' },
      region: { type: 'string' },
    },
  });
  let secrets: string[] | undefined;
  if (values.secrets !== undefined) {
    const names = secretNames(readFileSync(values.secrets === '-' ? 0 : values.secrets, 'utf8'));
    if (!names) {
      console.error('Failed: --secrets is not the output of wrangler secret list --format json');
      process.exit(1);
    }
    secrets = names;
  }
  if (values.region !== undefined && values.region !== 'public' && values.region !== 'fedramp_high') {
    console.error('Failed: --region is public or fedramp_high');
    process.exit(1);
  }
  const report = preflight(unstable_readConfig({ config: values.config }), {
    secrets,
    address: values.address,
    region: values.region,
    regionFromEnv: process.env.CLOUDFLARE_COMPLIANCE_REGION,
  });
  for (const warning of report.warnings) console.log(`Note: ${warning}`);
  if (report.failures.length > 0) {
    for (const failure of report.failures) console.error(`Failed: ${failure}`);
    process.exitCode = 1;
  } else {
    console.log(`Ready to deploy to ${report.hosts.join(', ')} in the ${report.region} compliance region.`);
  }
}
