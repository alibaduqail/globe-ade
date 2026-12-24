// Globe's colors, taken from the computer's theme. Dark only. The one accent
// comes from the space's gradient, see `spaceColors`.

import { Platform } from 'react-native';

export const colors = {
  background: '#1b1b1f',
  deep: '#17171e',
  raised: '#26262c',
  code: '#141419',
  bubble: '#393547',
  bubbleText: '#f7f5fd',
  text: '#e8e6f0',
  muted: '#aaa7b7',
  line: '#ffffff17',
  chip: '#ffffff12',
  request: '#302e39',
  requestLine: '#645b79',
  primary: '#615688',
  unread: '#d5c0ff',
  danger: '#ffaca9',
  warning: '#ffcc81',
  warningBack: '#3d3225',
  ok: '#a9e3c1',
  /** Text on a space's bright gradient. */
  onAccent: '#17171c',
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
  title: { fontSize: 17, lineHeight: 23, color: colors.text, fontWeight: '600' as const },
  code: { fontFamily: mono, fontSize: 13, lineHeight: 19, color: colors.text },
};
