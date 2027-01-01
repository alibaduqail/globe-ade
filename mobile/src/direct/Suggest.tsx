// A guest's suggestions for the one thread that their link names. The owner
// reads each in Globe and sends or declines it.

import { ScrollView, StyleSheet, Text, View } from 'react-native';
import { visible } from '../present.ts';
import { Button, Notice } from '../ui/common.tsx';
import { Composer } from '../ui/Composer.tsx';
import { CHROME_SCALE, colors, type } from '../ui/theme.ts';
import { direct, useDirect } from './platform.ts';
import { receiptLabel, suggestionProblem } from './suggest.ts';

export function Suggestions({ thread }: { thread: string }) {
  const { suggest, shell } = useDirect();
  if (!suggest) return null;
  const { box, draft, proposal, problem, withdrawing } = suggest;
  if (!box) return <Text style={type.small}>Loading your suggestions…</Text>;
  if (box.thread !== thread) {
    const title = shell?.threads.get(box.thread)?.title;
    return <Notice text={`Your link is for suggestions to ${title ? `“${visible(title)}”` : 'another thread'} only.`} />;
  }
  const waiting = box.receipts.filter((one) => one.state === 'pending').length;
  const why = draft ? suggestionProblem(draft, box.limits) : '';
  return (
    <>
      {box.receipts.length ? (
        <ScrollView style={styles.list} contentContainerStyle={styles.items} persistentScrollbar indicatorStyle="white">
          {box.receipts.map((receipt) => (
            <View key={receipt.id} style={styles.receipt}>
              <View style={styles.grow}>
                <Text numberOfLines={3} style={type.body}>{visible(receipt.text)}</Text>
                <Text
                  maxFontSizeMultiplier={CHROME_SCALE}
                  style={[type.small, receipt.state === 'failed' && { color: colors.warning }]}
                >
                  {receiptLabel(receipt)}
                </Text>
              </View>
              {receipt.state === 'pending' && box.active ? (
                <Button
                  label={withdrawing.includes(receipt.id) ? 'Withdrawing…' : 'Withdraw'}
                  tone="quiet"
                  disabled={withdrawing.includes(receipt.id)}
                  onPress={() => void direct.suggest.withdraw(receipt.id)}
                />
              ) : null}
            </View>
          ))}
        </ScrollView>
      ) : null}
      {problem ? <Notice text={problem} tone="warning" /> : null}
      {proposal && proposal.state !== 'pending' ? (
        <Notice text={visible(proposal.problem ?? '')} tone="warning">
          {proposal.state === 'uncertain' && box.active ? (
            <Button label="Send the same suggestion again" tone="quiet" onPress={() => void direct.suggest.again(proposal.id)} />
          ) : null}
          <Button label="OK" tone="quiet" onPress={direct.suggest.dismiss} />
        </Notice>
      ) : null}
      {box.active ? (
        <>
          <Text maxFontSizeMultiplier={CHROME_SCALE} style={type.small}>
            {waiting >= box.limits.pending
              ? 'The owner has all the suggestions they take at once. Wait for an answer, or withdraw one.'
              : 'The owner reads each suggestion in Globe before the agent gets it.'}
          </Text>
          {why ? <Notice text={why} tone="warning" /> : null}
          <Composer
            label="Suggestion"
            placeholder="Suggest a message"
            text={draft}
            write={direct.suggest.write}
            send={{
              label: proposal?.state === 'pending' ? 'Suggesting' : 'Suggest',
              disabled: !direct.suggest.canPropose(),
              press: () => void direct.suggest.send(),
            }}
          />
        </>
      ) : (
        <Notice text="Your guest access ended. What the owner did with each suggestion stays above." />
      )}
    </>
  );
}

const styles = StyleSheet.create({
  list: { flexGrow: 0, maxHeight: 180 },
  items: { gap: 6 },
  receipt: {
    flexDirection: 'row', alignItems: 'center', gap: 8, padding: 12, borderRadius: 16, backgroundColor: colors.raised,
  },
  grow: { flex: 1 },
});
