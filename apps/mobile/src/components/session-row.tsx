import type { AgentSession } from '@padu/client';
import { sidebarAssistantExcerpt } from '@padu/client/sidebar-preview';
import { router } from 'expo-router';
import { ActivityIndicator, Pressable, StyleSheet, Text, View } from 'react-native';

import { ProviderIcon, providerBrandColor } from '@/components/provider-icon';
import { Radius, Spacing } from '@/constants/theme';
import { useTheme } from '@/hooks/use-theme';
import { sessionBusy } from '@/lib/mobile-runtime';
import {
  displaySessionTitle,
  providerLabel,
  relativeSessionTime,
  type SessionListItem,
} from '@/lib/session-presentation';

/** One task in the list: title, project, agent, and its live status. */
export function SessionRow({
  branch,
  item,
  onLongPress,
  onPress,
  previewLines = 0,
  selected = false,
}: {
  branch?: string | null;
  item: SessionListItem;
  onLongPress: () => void;
  /** Overrides the default push navigation — used by the wide two-pane. */
  onPress?: () => void;
  /** Shared line count for both excerpts. Zero keeps the compact row. */
  previewLines?: number;
  /** Highlights the row when its session sits in the side detail pane. */
  selected?: boolean;
}) {
  const theme = useTheme();
  const session = item.session;
  const status = statusPresentation(session, theme);
  const userPreview = previewLines > 0 ? session.last_user_preview : null;
  const assistantPreview = previewLines > 0 ? sidebarAssistantExcerpt(session, session) : null;
  const handlePress = onPress ?? (() => router.push({ pathname: '/session/[id]', params: { id: session.id } }));
  return (
    <Pressable
      accessibilityHint="Long press for actions"
      accessibilityLabel={`${displaySessionTitle(session)}, ${item.projectName}${branch ? `, ${branch}` : ''}${session.pinned_at != null ? ', pinned' : ''}${status ? `, ${status.label}` : ''}`}
      accessibilityRole="button"
      accessibilityState={{ selected }}
      delayLongPress={350}
      onLongPress={onLongPress}
      onPress={handlePress}
      style={({ pressed }) => [
        styles.row,
        {
          backgroundColor: selected
            ? theme.backgroundSelected
            : pressed
              ? theme.backgroundSelected
              : theme.surface,
          borderColor: selected ? theme.accent : theme.border,
        },
      ]}>
      <View style={styles.copy}>
        <Text numberOfLines={2} style={[styles.title, { color: theme.text }]}>
          {displaySessionTitle(session)}
        </Text>
        <View style={styles.metadata}>
          <Text
            numberOfLines={1}
            style={[
              styles.metaText,
              { color: theme.textSecondary },
              branch ? styles.projectName : null,
            ]}>
            {item.projectName}
          </Text>
          {branch ? (
            <>
              <Text style={[styles.bullet, { color: theme.textGhost }]}>·</Text>
              <Text numberOfLines={1} style={[styles.metaText, styles.branchName, { color: theme.textTertiary }]}>
                {branch}
              </Text>
            </>
          ) : null}
          <Text style={[styles.bullet, { color: theme.textGhost }]}>·</Text>
          <View style={styles.providerBadge}>
            <ProviderIcon
              color={providerBrandColor(session.provider) ?? theme.textTertiary}
              provider={session.provider}
              size={13}
            />
            <Text style={[styles.metaText, { color: theme.textTertiary }]}>
              {providerLabel(session.provider)}
            </Text>
          </View>
        </View>
        {userPreview ? (
          <View style={styles.previewRow}>
            <Text style={[styles.previewLabel, { color: theme.textGhost }]}>You:</Text>
            <Text numberOfLines={previewLines} style={[styles.preview, { color: theme.textTertiary }]}>
              {userPreview}
            </Text>
          </View>
        ) : null}
        {assistantPreview ? (
          <View style={styles.previewRow}>
            <Text style={[styles.previewLabel, { color: theme.textGhost }]}>AI:</Text>
            <Text
              numberOfLines={previewLines}
              style={[styles.preview, { color: session.status === 'working' || session.status === 'connecting' ? theme.textSecondary : theme.textTertiary }]}>
              {assistantPreview}
            </Text>
          </View>
        ) : null}
      </View>
      <View style={styles.trailing}>
        <Text style={[styles.time, { color: theme.textTertiary }]}>
          {relativeSessionTime(item.timestamp)}
        </Text>
        {status && (
          <View style={styles.statusLine}>
            {status.spinner
              ? <ActivityIndicator color={status.color} size="small" style={styles.spinner} />
              : <View style={[styles.dot, { backgroundColor: status.color }]} />}
            <Text style={[styles.statusLabel, { color: status.color }]}>{status.label}</Text>
          </View>
        )}
      </View>
    </Pressable>
  );
}

function statusPresentation(
  session: AgentSession,
  theme: ReturnType<typeof useTheme>,
): { label: string; color: string; spinner: boolean } | null {
  if (session.status === 'waiting') {
    return { label: 'Needs input', color: theme.warning, spinner: false };
  }
  if (sessionBusy(session)) {
    return { label: 'Working', color: theme.success, spinner: true };
  }
  if (session.status === 'failed') {
    return { label: 'Failed', color: theme.danger, spinner: false };
  }
  return null;
}

const styles = StyleSheet.create({
  row: {
    borderRadius: Radius.medium,
    borderWidth: StyleSheet.hairlineWidth,
    flexDirection: 'row',
    gap: 12,
    marginBottom: 8,
    marginHorizontal: Spacing.three,
    minHeight: 74,
    paddingHorizontal: 14,
    paddingVertical: 12,
  },
  copy: { flex: 1, justifyContent: 'center' },
  title: { fontSize: 15.5, fontWeight: '600', letterSpacing: -0.15, lineHeight: 20 },
  metadata: { alignItems: 'center', flexDirection: 'row', marginTop: 6, minWidth: 0 },
  previewRow: { flexDirection: 'row', gap: 4, marginTop: Spacing.one },
  previewLabel: { fontSize: 12.5, lineHeight: 16 },
  preview: { flex: 1, fontSize: 12.5, lineHeight: 16 },
  metaText: { flexShrink: 1, fontSize: 12.5 },
  projectName: { flexGrow: 0, maxWidth: '46%' },
  branchName: { flexShrink: 1 },
  bullet: { fontSize: 12, marginHorizontal: 6 },
  providerBadge: { alignItems: 'center', flexDirection: 'row', gap: 5 },
  trailing: { alignItems: 'flex-end', gap: 6, justifyContent: 'center', minWidth: 64 },
  time: { fontSize: 11.5 },
  statusLine: { alignItems: 'center', flexDirection: 'row', gap: 5 },
  dot: { borderRadius: Radius.pill, height: 7, width: 7 },
  spinner: { height: 12, transform: [{ scale: 0.6 }], width: 12 },
  statusLabel: { fontSize: 11.5, fontWeight: '600' },
});
