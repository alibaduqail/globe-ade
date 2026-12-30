// Model and effort for the next prompt, only from what the accounts offer. Each
// choice goes straight back to the screen that opened this sheet.

import { CommonActions } from '@react-navigation/native';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useState } from 'react';
import {
  Keyboard,
  Platform,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  View,
} from 'react-native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { capitalize, findModel, sameModel, visible, withModel } from '../present.ts';
import type { ModelGroup, Settings } from '../protocol.ts';
import { FindField } from '../ui/common.tsx';
import { AgentLogo, Icon } from '../ui/Icon.tsx';
import { useKeyboardHeight, useModels } from '../ui/phone.ts';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import type { Routes } from './routes.ts';

/** The agent whose logo stands for a group of models. */
const agentOf = (group: ModelGroup) =>
  group.models[0]?.model.provider ?? group.name.split(' ')[0]!.toLowerCase();

export function ModelScreen({ navigation, route }: NativeStackScreenProps<Routes, 'Model'>) {
  const { from, settings, computer } = route.params;
  const { groups } = useModels(computer);
  const insets = useSafeAreaInsets();
  const keyboard = useKeyboardHeight();
  const [picked, setPicked] = useState<string | null>(null);
  const [older, setOlder] = useState(false);
  const [find, setFind] = useState('');
  const [efforts, setEfforts] = useState(false);

  const chosen = findModel(groups, settings.model);
  const effort = settings.effort ?? chosen?.effort_if_unset;
  const group =
    groups.find((g) => g.name === picked) ??
    groups.find((g) => g.models.some((m) => sameModel(m.model, settings.model))) ??
    groups[0];
  const wanted = find.trim().toLowerCase();
  // A search looks through every agent's models, older ones too.
  const shown = wanted
    ? groups.flatMap((g) => g.models).filter((m) => m.name.toLowerCase().includes(wanted))
    : (group?.models ?? []).filter((m) => older || !m.older || sameModel(m.model, settings.model));
  const hidden = wanted ? 0 : (group?.models.length ?? 0) - shown.length;

  function change(next: Settings) {
    navigation.setParams({ settings: next });
    navigation.dispatch({ ...CommonActions.setParams({ chosen: next }), source: from });
  }

  return (
    // Not collapsable: iOS lays out a list right under a sheet's root by itself,
    // over everything else there.
    <View
      collapsable={false}
      // The keyboard covers the end of a sheet on iOS. Android moves the sheet.
      style={[styles.sheet, Platform.OS === 'ios' && { paddingBottom: keyboard }]}
    >
      <View style={styles.columns}>
        {groups.length > 1 ? (
          <View style={styles.rail}>
            {groups.map((g) => {
              const on = !wanted && g === group;
              return (
                <Pressable
                  key={g.name}
                  accessibilityRole="tab"
                  accessibilityLabel={visible(g.name)}
                  accessibilityState={{ selected: on }}
                  onPress={() => {
                    setPicked(g.name);
                    setFind('');
                  }}
                  style={[styles.agent, on && styles.on]}
                >
                  <AgentLogo provider={agentOf(g)} size={22} />
                </Pressable>
              );
            })}
          </View>
        ) : null}
        <ScrollView
          style={styles.list}
          contentContainerStyle={styles.models}
          keyboardShouldPersistTaps="handled"
        >
          {groups.length === 0 ? <Text style={type.small}>Asking your computer…</Text> : null}
          {group && !wanted ? (
            <View style={styles.heading}>
              <AgentLogo provider={agentOf(group)} size={14} />
              <Text accessibilityRole="header" style={styles.headingText}>
                {visible(group.name)}
              </Text>
            </View>
          ) : null}
          {group?.state === 'loading' && !wanted ? <Text style={styles.note}>Loading…</Text> : null}
          {group?.reason && !wanted ? (
            <Text style={styles.note}>{visible(group.reason)}</Text>
          ) : null}
          {shown.map((model) => {
            const on = sameModel(model.model, settings.model);
            return (
              <Pressable
                key={`${model.model.provider}/${model.model.backend}/${model.model.id}`}
                accessibilityRole="radio"
                accessibilityState={{ checked: on }}
                accessibilityLabel={visible(model.older ? `${model.name}, Older` : model.name)}
                onPress={() => change(withModel(groups, settings, model.model))}
                style={({ pressed }) => [styles.model, (on || pressed) && styles.on]}
              >
                {wanted ? <AgentLogo provider={model.model.provider} /> : null}
                <Text style={[type.label, styles.name]}>
                  {visible(model.name)}
                  {model.older ? <Text style={styles.older}>{'  Older'}</Text> : null}
                </Text>
                {on ? <Icon name="checkmark" size={20} color={colors.text} /> : null}
              </Pressable>
            );
          })}
          {wanted && !shown.length ? (
            <Text style={styles.note}>No model has “{find.trim()}” in its name.</Text>
          ) : null}
          {hidden > 0 ? (
            <Pressable
              accessibilityRole="button"
              accessibilityLabel="Show older models"
              onPress={() => setOlder(true)}
              style={styles.model}
            >
              <Text style={[type.label, { color: colors.muted }]}>Show older</Text>
            </Pressable>
          ) : null}
        </ScrollView>
      </View>
      <View style={[styles.foot, { paddingBottom: keyboard ? 10 : Math.max(insets.bottom, 12) }]}>
        {chosen?.efforts.length ? (
          <View style={styles.options}>
            {efforts
              ? chosen.efforts.map((level) => (
                  <Pressable
                    key={level}
                    accessibilityRole="radio"
                    accessibilityState={{ checked: level === effort }}
                    onPress={() => {
                      setEfforts(false);
                      change({ ...settings, effort: level });
                    }}
                    style={({ pressed }) => [styles.option, pressed && styles.on]}
                  >
                    <Text
                      maxFontSizeMultiplier={CHROME_SCALE}
                      style={[level === effort ? type.label : styles.value, styles.name]}
                    >
                      {capitalize(visible(level))}
                    </Text>
                    {level === effort ? (
                      <Icon name="checkmark" size={20} color={colors.text} />
                    ) : null}
                  </Pressable>
                ))
              : null}
            <Pressable
              accessibilityRole="button"
              accessibilityLabel={`Effort, ${capitalize(visible(effort ?? 'none'))}`}
              accessibilityHint={`For ${visible(chosen.name)}`}
              accessibilityState={{ expanded: efforts }}
              onPress={() => {
                Keyboard.dismiss();
                setEfforts(!efforts);
              }}
              style={({ pressed }) => [
                styles.option,
                efforts && styles.under,
                pressed && styles.on,
              ]}
            >
              <Text maxFontSizeMultiplier={CHROME_SCALE} style={[type.label, styles.name]}>
                Effort
              </Text>
              <Text maxFontSizeMultiplier={CHROME_SCALE} style={styles.value}>
                {effort ? capitalize(visible(effort)) : ''}
              </Text>
              <Icon name={efforts ? 'chevron-down' : 'chevron-up'} size={16} />
            </Pressable>
          </View>
        ) : null}
        <FindField label="Find a model" text={find} write={setFind} />
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  sheet: { flex: 1, paddingTop: 22 },
  columns: { flex: 1, flexDirection: 'row' },
  rail: {
    width: 60,
    alignItems: 'center',
    gap: 6,
    borderRightWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
  },
  agent: {
    width: 44,
    height: 44,
    borderRadius: 14,
    alignItems: 'center',
    justifyContent: 'center',
  },
  on: { backgroundColor: colors.chosen },
  list: { flex: 1 },
  models: { paddingHorizontal: 10, paddingBottom: 12 },
  heading: {
    flexDirection: 'row',
    alignItems: 'center',
    gap: 6,
    paddingHorizontal: 12,
    paddingBottom: 6,
  },
  headingText: { ...type.small, fontWeight: '600' },
  note: { ...type.small, padding: 12 },
  model: {
    minHeight: 46,
    flexDirection: 'row',
    alignItems: 'center',
    gap: 10,
    paddingHorizontal: 12,
    paddingVertical: 10,
    borderRadius: 14,
  },
  name: { flex: 1 },
  older: { fontSize: 12, color: colors.muted },
  foot: { gap: 14, paddingHorizontal: 14, paddingTop: 8 },
  options: { borderRadius: 18, overflow: 'hidden', backgroundColor: colors.raised },
  option: { minHeight: 48, flexDirection: 'row', alignItems: 'center', gap: 6, paddingHorizontal: 16 },
  under: { borderTopWidth: StyleSheet.hairlineWidth, borderColor: colors.line },
  value: { ...type.body, color: colors.muted },
});
