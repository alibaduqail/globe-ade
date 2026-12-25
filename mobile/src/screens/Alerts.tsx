// Which alerts this phone shows while Globe is closed.

import { useState } from 'react';
import { Linking, Platform, View } from 'react-native';
import type { ConnectState } from '../client.ts';
import type { Level } from '../connect/alerts.ts';
import { LEVELS, alertsTrouble } from '../present-connect.ts';
import { Button, Notice } from '../ui/common.tsx';
import { Row, Section } from '../ui/Page.tsx';
import { client } from '../ui/phone.ts';

export function AlertsSection({ connect, join }: { connect: ConnectState; join: () => void }) {
  const [busy, setBusy] = useState(false);
  const [refused, setRefused] = useState<{ code: string; message: string } | null>(null);
  // Android has none, and a build without a relay says nothing about Globe Connect.
  if (Platform.OS !== 'ios' || connect.phase === 'unavailable') return null;
  if (connect.phase !== 'joined' || !connect.alerts) {
    const first = connect.phase === 'signed_out' || connect.phase === 'joining';
    return (
      <Section title="Alerts">
        <Row
          first
          more={first}
          icon="notifications-outline"
          label="Alerts need Globe Connect"
          detail={first ? 'Sign in, and your agents can reach you here.' : undefined}
          press={first ? join : undefined}
        />
      </Section>
    );
  }
  const { alerts } = connect;
  const code = alerts.code ?? refused?.code;
  const trouble = alertsTrouble(alerts) ?? refused?.message;

  async function choose(level: Level) {
    setBusy(true);
    setRefused(await client.connect.setAlerts(level));
    setBusy(false);
  }

  return (
    <View>
      <Section
        title="Alerts"
        foot="Your computer seals each one for this phone. Globe Connect and Apple see that one went out, and not what it says."
      >
        {LEVELS.map(({ level, label }, at) => (
          <Row
            key={level}
            first={at === 0}
            icon={level === alerts.level ? 'checkmark-circle' : 'ellipse-outline'}
            tone={level === alerts.level ? 'link' : 'plain'}
            label={label}
            chosen={level === alerts.level}
            disabled={busy}
            press={() => void choose(level)}
          />
        ))}
      </Section>
      {trouble ? (
        <View style={{ marginTop: -12, marginBottom: 24 }}>
          <Notice text={trouble} tone="warning">
            {code === 'not_allowed' ? (
              <Button label="Open settings" tone="quiet" onPress={() => void Linking.openSettings()} />
            ) : null}
          </Notice>
        </View>
      ) : null}
    </View>
  );
}
