// Model and effort for the next prompt, only from what the accounts offer.

import { Modal, Pressable, ScrollView, StyleSheet, Text, View } from 'react-native';
import { SafeAreaView } from 'react-native-safe-area-context';
import { capitalize, findModel, sameModel, visible, withModel } from '../present.ts';
import type { ModelGroup, Settings } from '../protocol.ts';
import { Button } from '../ui/common.tsx';
import { useReduceMotion } from '../ui/phone.ts';
import { colors, type } from '../ui/theme.ts';

export function ModelSheet({
  open,
  groups,
  settings,
  change,
  close,
}: {
  open: boolean;
  groups: ModelGroup[];
  settings: Settings;
  change: (settings: Settings) => void;
  close: () => void;
}) {
  const reduce = useReduceMotion();
  const chosen = findModel(groups, settings.model);
  const effort = settings.effort ?? chosen?.effort_if_unset;
  return (
    <Modal
      visible={open}
      animationType={reduce ? 'none' : 'slide'}
      presentationStyle="pageSheet"
      onRequestClose={close}
    >
      <SafeAreaView edges={['bottom']} style={styles.sheet}>
        <View style={styles.bar}>
          <Text accessibilityRole="header" style={[type.title, styles.title]}>
            Model and effort
          </Text>
          <Button label="Done" tone="quiet" onPress={close} />
        </View>
        <ScrollView contentContainerStyle={styles.body}>
          {chosen && chosen.efforts.length ? (
            <>
              <Text style={styles.heading}>Effort</Text>
              <View style={styles.efforts}>
                {chosen.efforts.map((level) => (
                  <Pressable
                    key={level}
                    accessibilityRole="radio"
                    accessibilityState={{ checked: level === effort }}
                    onPress={() => change({ ...settings, effort: level })}
                    style={[styles.effort, level === effort && styles.on]}
                  >
                    <Text style={type.body}>{capitalize(visible(level))}</Text>
                  </Pressable>
                ))}
              </View>
            </>
          ) : null}
          {groups.length === 0 ? <Text style={type.small}>Asking your computer…</Text> : null}
          {groups.map((group) => (
            <View key={group.name}>
              <Text style={styles.heading}>{visible(group.name)}</Text>
              {group.state === 'loading' ? <Text style={type.small}>Loading…</Text> : null}
              {group.reason ? <Text style={type.small}>{visible(group.reason)}</Text> : null}
              {group.models.map((model) => {
                const on = sameModel(model.model, settings.model);
                return (
                  <Pressable
                    key={`${model.model.backend}/${model.model.id}`}
                    accessibilityRole="radio"
                    accessibilityState={{ checked: on }}
                    // Without this VoiceOver reads the drawn check mark aloud.
                    accessibilityLabel={visible(model.older ? `${model.name}, Older` : model.name)}
                    onPress={() => change(withModel(groups, settings, model.model))}
                    style={[styles.model, on && styles.on]}
                  >
                    <Text style={[type.body, styles.name]}>{visible(model.name)}</Text>
                    {model.older ? <Text style={type.small}>Older</Text> : null}
                    <Text style={type.body}>{on ? '✓' : ' '}</Text>
                  </Pressable>
                );
              })}
            </View>
          ))}
        </ScrollView>
      </SafeAreaView>
    </Modal>
  );
}

const styles = StyleSheet.create({
  sheet: { flex: 1, backgroundColor: colors.background },
  bar: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    paddingLeft: 20,
    paddingRight: 8,
    paddingTop: 12,
  },
  title: { flexShrink: 1 },
  body: { padding: 16, gap: 8 },
  heading: { ...type.small, fontWeight: '700', textTransform: 'uppercase', marginVertical: 8 },
  efforts: { flexDirection: 'row', flexWrap: 'wrap', gap: 8 },
  effort: {
    minHeight: 44,
    minWidth: 72,
    alignItems: 'center',
    justifyContent: 'center',
    paddingHorizontal: 14,
    borderRadius: 12,
    backgroundColor: colors.chip,
  },
  model: {
    minHeight: 48,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    paddingHorizontal: 14,
    paddingVertical: 8,
    borderRadius: 12,
    marginBottom: 4,
    backgroundColor: colors.chip,
  },
  name: { flex: 1 },
  on: { backgroundColor: colors.primary },
});
