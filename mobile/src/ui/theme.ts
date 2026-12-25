// The app's colors and text sizes. Dark only. Neutral greys with one blue for
// what can be pressed next. A space's own colors show only in its badge.

import { Platform } from 'react-native';

export const colors = {
  background: '#0d0d0d',
  /** Cards, the composer, a prompt's bubble. */
  raised: '#191919',
  /** Something chosen or pressed on `raised` or on the background. */
  chosen: '#29292b',
  /** Menus, which float over everything. */
  floating: '#212123',
  code: '#141415',
  text: '#f4f4f5',
  /** Text that was already read, or that names what is next to it. */
  muted: '#929298',
  line: '#ffffff14',
  tint: '#2d5fee',
  /** Blue text. `tint` is too dark to read on the background. */
  link: '#7aa2ff',
  danger: '#ff7a7d',
  dangerBack: '#3a1517',
  warning: '#ffb84d',
  warningBack: '#2a1c0c',
  warningLine: '#5e4116',
  ok: '#4ad58c',
  /** Text on a space's bright gradient. */
  onBadge: '#17171c',
};

export const mono = Platform.select({ ios: 'Menlo', default: 'monospace' });

/**
 * How far the text on fixed controls grows. Past this, the largest text sizes
 * push the answer buttons off the screen. Text that can scroll grows in full.
 */
export const CHROME_SCALE = 1.6;

/** Text sizes. All of them follow the phone's text size setting. */
export const type = {
  body: { fontSize: 16, lineHeight: 23, color: colors.text },
  small: { fontSize: 13, lineHeight: 18, color: colors.muted },
  label: { fontSize: 16, lineHeight: 22, color: colors.text, fontWeight: '500' as const },
  title: { fontSize: 17, lineHeight: 23, color: colors.text, fontWeight: '700' as const },
  code: { fontFamily: mono, fontSize: 13, lineHeight: 19, color: colors.text },
};
