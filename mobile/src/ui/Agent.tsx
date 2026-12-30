// Who wrote something: the provider's logo on its own color, as on the
// computer. Not read aloud, because the name always stands beside it.

import { Image, StyleSheet, Text, View } from 'react-native';
import { badgeLetter, initial } from '../present-boards.ts';
import type { Author } from '../protocol.ts';
import { Icon, LOGOS } from './Icon.tsx';

const TILES: Record<string, { back: string; logo: string }> = {
  claude: { back: '#d97757', logo: '#ffffff' },
  codex: { back: '#ffffff', logo: '#0d0d0d' },
  chatgpt: { back: '#ffffff', logo: '#0d0d0d' },
};

export function Avatar({ by, size = 36, round = false, badge = false }: { by: Author; size?: number; round?: boolean; badge?: boolean }) {
  const provider = by.kind === 'user' || by.kind === 'globe' ? '' : (by.provider ?? '');
  const tile = Object.hasOwn(TILES, provider) ? TILES[provider] : undefined;
  const back = tile?.back ?? (by.kind === 'globe' ? '#ffffff1f' : '#e9e6f2');
  const person = badge && (by.kind === 'main' || by.kind === 'task') ? badgeLetter(by) : null;
  return (
    <View
      accessibilityElementsHidden
      importantForAccessibility="no-hide-descendants"
      style={[
        styles.tile,
        { width: size, height: size, borderRadius: size * (round ? 0.5 : 0.3), backgroundColor: back },
      ]}
    >
      {tile ? (
        <Image
          source={LOGOS[provider]}
          tintColor={tile.logo}
          style={{ width: size * 0.625, height: size * 0.625 }}
        />
      ) : by.kind === 'globe' ? (
        <Icon name="globe-outline" size={size * 0.6} color="#e9e6f2" />
      ) : (
        <Text allowFontScaling={false} style={[styles.letter, { fontSize: size * 0.45 }]}>
          {initial(by)}
        </Text>
      )}
      {person ? <Text allowFontScaling={false} style={[styles.badge, { backgroundColor: person.color }]}>{person.letter}</Text> : null}
    </View>
  );
}

const styles = StyleSheet.create({
  tile: { alignItems: 'center', justifyContent: 'center' },
  badge: {
    position: 'absolute', bottom: -3, right: -3, width: 19, height: 19,
    lineHeight: 15, borderWidth: 2, borderColor: '#1b1b1f', borderRadius: 10,
    overflow: 'hidden', textAlign: 'center', color: '#fff', fontSize: 10, fontWeight: '700',
  },
  letter: { color: '#1d1a26', fontWeight: '700' },
});
