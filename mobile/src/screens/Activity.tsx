import type { CompositeScreenProps } from '@react-navigation/native';
import type { NativeBottomTabScreenProps } from '@react-navigation/bottom-tabs/unstable';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useEffect, useState } from 'react';
import { Pressable, ScrollView, Text, View } from 'react-native';
import { ago, visible } from '../present.ts';
import { Button } from '../ui/common.tsx';
import { client, useClient, useMinute } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';
import type { HomeTabs, Routes } from './routes.ts';

type Props = CompositeScreenProps<
  NativeBottomTabScreenProps<HomeTabs, 'Activity'>,
  NativeStackScreenProps<Routes>
>;

export function ActivityScreen({ navigation }: Props) {
  const { spaces, threads } = useClient();
  useEffect(() => client.openList(), []);
  const [days, setDays] = useState(7);
  const now = useMinute();
  const start = new Date(now);
  start.setHours(0, 0, 0, 0);
  start.setDate(start.getDate() - days + 1);
  const recent = threads
    .filter((t) => t.active_ms >= start.getTime())
    .sort((a, b) => b.active_ms - a.active_ms);
  const counts = new Map<string, number>();
  for (const t of recent) counts.set(t.space, (counts.get(t.space) ?? 0) + 1);
  return (
    <ScrollView
      contentInsetAdjustmentBehavior="automatic"
      contentContainerStyle={{ padding: 16, gap: 14 }}
    >
      <View style={{ flexDirection: 'row', gap: 8 }}>
        {[1, 7, 30, 90].map((n) => (
          <Button
            key={n}
            label={n === 1 ? 'Today' : n + 'd'}
            tone={days === n ? 'primary' : 'plain'}
            style={{ flex: 1 }}
            onPress={() => setDays(n)}
          />
        ))}
      </View>
      <Text style={type.title}>{recent.length} active threads</Text>
      <Text style={type.small}>
        {recent.filter((t) => t.needs_attention).length} need you ·{' '}
        {recent.filter((t) => t.unread).length} unread
      </Text>
      {spaces.map(({ id, name }) => {
        const count = counts.get(id);
        return count ? (
          <Pressable
            key={id}
            accessibilityRole="button"
            style={{ gap: 8 }}
            onPress={() => navigation.navigate('Threads', { space: id })}
          >
            <Text style={type.label}>
              {visible(name)} · {count}
            </Text>
            <View style={{ backgroundColor: colors.chosen, borderRadius: 6 }}>
              <View
                style={{
                  width: `${(100 * count) / recent.length}%`,
                  backgroundColor: colors.tint,
                  height: 10,
                  borderRadius: 6,
                }}
              />
            </View>
          </Pressable>
        ) : null;
      })}
      {recent.map((t) => (
        <Pressable
          key={t.id}
          accessibilityRole="button"
          style={{ paddingVertical: 8 }}
          onPress={() => navigation.navigate('Thread', { id: t.id })}
        >
          <Text style={type.label}>{visible(t.title)}</Text>
          <Text style={type.small}>
            {t.state} · {ago(t.active_ms, now)}
          </Text>
        </Pressable>
      ))}
    </ScrollView>
  );
}
