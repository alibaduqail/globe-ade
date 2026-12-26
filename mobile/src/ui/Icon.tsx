// Icons and the agents' logos. Neither is read aloud: what they are part of
// says its own name.

import Ionicons from '@expo/vector-icons/Ionicons';
import type { ComponentProps } from 'react';
import { Image, View } from 'react-native';
import { colors } from './theme.ts';

export type IconName = ComponentProps<typeof Ionicons>['name'];

export function Icon({
  name,
  size = 18,
  color = colors.muted,
}: {
  name: IconName;
  size?: number;
  color?: string;
}) {
  return (
    <View accessibilityElementsHidden importantForAccessibility="no-hide-descendants">
      <Ionicons name={name} size={size} color={color} />
    </View>
  );
}

export const LOGOS: Record<string, number> = {
  claude: require('../../assets/providers/claude.png'),
  codex: require('../../assets/providers/chatgpt.png'),
  chatgpt: require('../../assets/providers/chatgpt.png'),
};

/** The agent's logo in its own colors, or a plain icon for one without a logo. */
export function AgentLogo({ provider, size = 18 }: { provider: string; size?: number }) {
  const logo = Object.hasOwn(LOGOS, provider) ? LOGOS[provider] : undefined;
  if (logo === undefined) return <Icon name="sparkles" size={size} />;
  return (
    <Image
      accessibilityElementsHidden
      importantForAccessibility="no"
      source={logo}
      style={{ width: size, height: size }}
    />
  );
}
