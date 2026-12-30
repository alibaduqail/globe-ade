// One block of a reply. Agent text is untrusted: HTML shows as its own source,
// images are never loaded, and a link shows its address before it opens.

import type { Token, Tokens } from 'marked';
import * as Clipboard from 'expo-clipboard';
import { memo, useState, type ReactNode } from 'react';
import { Alert, Linking, ScrollView, StyleSheet, Text, View } from 'react-native';
import { decodeEntities, lex, linkTarget } from '../markdown.ts';
import { IconButton } from './common.tsx';
import { colors, mono, type } from './theme.ts';

export function confirmLink(href: string) {
  const { address, openable } = linkTarget(href);
  Alert.alert(openable ? 'Open this link?' : 'This link can’t be opened here', address, [
    { text: 'Cancel', style: 'cancel' },
    { text: 'Copy address', onPress: () => void Clipboard.setStringAsync(address) },
    ...(openable
      ? [{ text: 'Open', onPress: () => void Linking.openURL(decodeEntities(href)) }]
      : []),
  ]);
}

type Names = ReadonlyMap<string, string>;

function namesIn(text: string, names?: Names): ReactNode {
  if (!names?.size) return text;
  let at = 0;
  const parts: ReactNode[] = [];
  for (const match of text.matchAll(/(?<![a-z0-9_@-])@[a-z0-9_-]+/gi)) {
    const name = names.get(match[0].toLowerCase());
    if (name === undefined) continue;
    parts.push(text.slice(at, match.index));
    parts.push(<Text key={match.index} style={styles.mention}>@{name}</Text>);
    at = match.index + match[0].length;
  }
  return parts.length ? [...parts, text.slice(at)] : text;
}

function inline(tokens: Token[] | undefined, names?: Names): ReactNode[] {
  return (tokens ?? []).map((token, index) => {
    const nested = () => inline((token as Tokens.Generic).tokens, names);
    switch (token.type) {
      case 'strong':
        return (
          <Text key={index} style={styles.strong}>
            {nested()}
          </Text>
        );
      case 'em':
        return (
          <Text key={index} style={styles.em}>
            {nested()}
          </Text>
        );
      case 'del':
        return (
          <Text key={index} style={styles.del}>
            {nested()}
          </Text>
        );
      case 'codespan':
        return (
          <Text key={index} style={styles.codespan}>
            {token.text}
          </Text>
        );
      case 'br':
        return '\n';
      case 'link':
      case 'image':
        return (
          <Text
            key={index}
            accessibilityRole="link"
            onPress={() => confirmLink(token.href)}
            style={styles.link}
          >
            {token.type === 'image'
              ? `Image: ${decodeEntities(token.text || 'no description')}`
              : inline(token.tokens)}
          </Text>
        );
      case 'checkbox':
        return null;
      case 'html':
        return token.raw;
      default:
        return (token as Tokens.Generic).tokens
          ? nested()
          : namesIn(decodeEntities((token as Tokens.Text).text ?? token.raw), names);
    }
  });
}

export function CodeBlock({ code, label }: { code: string; label: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <View style={styles.code}>
      <View style={styles.codeBar}>
        <Text style={type.small}>{label}</Text>
        <IconButton
          label={copied ? 'Copied' : 'Copy the code'}
          icon={copied ? 'checkmark' : 'copy-outline'}
          size={16}
          onPress={() => {
            void Clipboard.setStringAsync(code);
            setCopied(true);
          }}
        />
      </View>
      <ScrollView horizontal contentContainerStyle={styles.codeBody}>
        <Text selectable style={type.code}>
          {code}
        </Text>
      </ScrollView>
    </View>
  );
}

function Table({ table, names }: { table: Tokens.Table; names?: Names }) {
  // A column is as wide as its longest cell, within limits.
  const widths = table.header.map((head, column) => {
    const longest = Math.max(
      head.text.length,
      ...table.rows.map((row) => row[column]?.text.length ?? 0),
    );
    return Math.min(260, Math.max(72, longest * 9 + 20));
  });
  return (
    <ScrollView horizontal style={styles.block}>
      <View style={styles.table}>
        {[table.header, ...table.rows].map((row, line) => (
          <View key={line} style={[styles.tableRow, line === 0 && styles.tableHead]}>
            {row.map((cell, column) => (
              <Text
                key={column}
                selectable={!names}
                style={[
                  type.body,
                  styles.cell,
                  line === 0 && styles.strong,
                  { width: widths[column], textAlign: table.align[column] ?? 'left' },
                ]}
              >
                {inline(cell.tokens, names)}
              </Text>
            ))}
          </View>
        ))}
      </View>
    </ScrollView>
  );
}

/** A post, which has `names`, is copied from its menu. A long press opens that. */
function block(token: Token, index: number, names?: Names): ReactNode {
  switch (token.type) {
    case 'space':
    case 'def':
      return null;
    case 'heading':
      return (
        <Text
          key={index}
          accessibilityRole="header"
          selectable={!names}
          style={[type.title, styles.block, { fontSize: token.depth < 3 ? 19 : 17 }]}
        >
          {inline(token.tokens, names)}
        </Text>
      );
    case 'code':
      return <CodeBlock key={index} code={token.text} label={token.lang || 'Code'} />;
    case 'table':
      return <Table key={index} table={token as Tokens.Table} names={names} />;
    case 'hr':
      return <View key={index} style={styles.rule} />;
    case 'blockquote':
      return (
        <View key={index} style={styles.quote}>
          {(token as Tokens.Blockquote).tokens.map((child, i) => block(child, i, names))}
        </View>
      );
    case 'list': {
      const list = token as Tokens.List;
      return (
        <View key={index} style={styles.block}>
          {list.items.map((item, i) => (
            <View key={i} style={styles.listItem}>
              <Text style={[type.body, styles.marker]}>
                {item.task
                  ? item.checked
                    ? '☑'
                    : '☐'
                  : list.ordered
                    ? `${Number(list.start || 1) + i}.`
                    : '•'}
              </Text>
              <View style={styles.listBody}>
                {item.tokens.map((child, n) => block(child, n, names))}
              </View>
            </View>
          ))}
        </View>
      );
    }
    case 'html':
      return (
        <Text key={index} selectable={!names} style={[type.code, styles.block]}>
          {token.raw.trimEnd()}
        </Text>
      );
    case 'checkbox':
      return null;
    default: {
      const { tokens, text, raw } = token as Tokens.Generic;
      return (
        <Text key={index} selectable={!names} style={[type.body, styles.block]}>
          {tokens ? inline(tokens, names) : namesIn(decodeEntities(text ?? raw), names)}
        </Text>
      );
    }
  }
}

export const MarkdownBlock = memo(function MarkdownBlock({ raw, names }: { raw: string; names?: Names }) {
  return <>{lex(raw).map((token, index) => block(token, index, names))}</>;
});

const styles = StyleSheet.create({
  mention: { color: '#bccdff', backgroundColor: '#30416a', fontWeight: '500' },
  block: { marginVertical: 4 },
  strong: { fontWeight: '700' },
  em: { fontStyle: 'italic' },
  del: { textDecorationLine: 'line-through' },
  codespan: { fontFamily: mono, fontSize: 14, color: colors.muted },
  link: { color: colors.link, fontWeight: '500' },
  code: {
    marginVertical: 6,
    borderRadius: 14,
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    backgroundColor: colors.code,
  },
  codeBar: {
    flexDirection: 'row',
    alignItems: 'center',
    justifyContent: 'space-between',
    paddingLeft: 14,
    paddingRight: 6,
    paddingTop: 4,
  },
  codeBody: { paddingHorizontal: 14, paddingBottom: 14 },
  table: {
    borderWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
    borderRadius: 14,
    overflow: 'hidden',
  },
  tableRow: {
    flexDirection: 'row',
    borderTopWidth: StyleSheet.hairlineWidth,
    borderColor: colors.line,
  },
  tableHead: { borderTopWidth: 0, backgroundColor: colors.raised },
  cell: { paddingHorizontal: 10, paddingVertical: 6 },
  rule: { height: StyleSheet.hairlineWidth, backgroundColor: colors.line, marginVertical: 10 },
  quote: { borderLeftWidth: 3, borderColor: colors.chosen, paddingLeft: 12, marginVertical: 4 },
  listItem: { flexDirection: 'row', gap: 8 },
  marker: { marginVertical: 4, minWidth: 18, color: colors.muted },
  listBody: { flex: 1 },
});
