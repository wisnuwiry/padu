import { useQuery, useQueryClient } from '@tanstack/react-query';
import type { OnDemandQuota, PlanUsage, ProviderKind } from '@padu/client';
import {
  formatQuotaDollars,
  formatRemainingPercent,
  quotaRemaining,
  quotaResetStamp,
  quotaTone,
  showOnDemandHint,
  supportsAccountQuota,
  worstQuotaRemaining,
} from '@padu/client';
import { ActivityIndicator, Pressable, StyleSheet, Text, View } from 'react-native';

import { PaduIcon } from '@/components/padu-icon';
import { Radius, Spacing } from '@/constants/theme';
import { useDaemonSettings } from '@/hooks/use-daemon-data';
import { useTheme } from '@/hooks/use-theme';
import { daemonKeys, fetchPlanUsage } from '@/lib/daemon-api';
import { useDaemon } from '@/lib/daemon-context';

const ACCOUNT_QUOTA_STALE_MS = 120_000;

/**
 * Cursor / Grok Build account quota. English copy matches the desktop catalog;
 * the mobile app has no locale catalog of its own.
 */
export function QuotaCard({
  provider,
  insetBottom = 0,
}: {
  provider: ProviderKind;
  /** Extra space so a floating compose button does not cover the card. */
  insetBottom?: number;
}) {
  const theme = useTheme();
  const { activeProfile, client, phase } = useDaemon();
  const settings = useDaemonSettings();
  const queryClient = useQueryClient();
  const profileId = activeProfile?.id ?? 'disconnected';
  const enabled =
    supportsAccountQuota(provider) && phase === 'connected' && Boolean(client && settings.data);
  const quota = useQuery({
    queryKey: daemonKeys.planUsage(profileId, provider),
    queryFn: async () => {
      const sibling: ProviderKind = provider === 'cursor' ? 'grok' : 'cursor';
      const ownKey = daemonKeys.planUsage(profileId, provider);
      const siblingKey = daemonKeys.planUsage(profileId, sibling);
      const cached = queryClient.getQueryData<PlanUsage>(siblingKey);
      const siblingUpdatedAt = queryClient.getQueryState(siblingKey)?.dataUpdatedAt ?? 0;
      const ownUpdatedAt = queryClient.getQueryState(ownKey)?.dataUpdatedAt ?? 0;
      // Reuse the sibling only for the first snapshot. A later interval or a
      // manual refresh must hit the network; returning the sibling every time
      // would refresh both timestamps and never fetch again.
      if (
        ownUpdatedAt === 0 &&
        cached?.included &&
        Date.now() - siblingUpdatedAt < ACCOUNT_QUOTA_STALE_MS
      ) {
        return cached;
      }
      const usage = await fetchPlanUsage(client!, provider, settings.data!);
      if (usage?.included) queryClient.setQueryData(siblingKey, usage);
      return usage;
    },
    enabled,
    staleTime: ACCOUNT_QUOTA_STALE_MS,
    refetchInterval: ACCOUNT_QUOTA_STALE_MS,
    refetchIntervalInBackground: false,
    retry: false,
  });

  if (!supportsAccountQuota(provider)) return null;

  const plan = quota.data ?? null;
  const error = quota.error instanceof Error ? quota.error.message : quota.error ? String(quota.error) : null;
  const loading = !plan && !error && (quota.isFetching || settings.isLoading);
  const legacy = Boolean(plan && !plan.included && plan.windows.length > 0);
  const title = legacy ? 'Grok' : 'Cursor';
  const badge =
    plan?.planLabel && plan.planLabel.toLowerCase() !== 'cursor' && plan.planLabel !== title
      ? plan.planLabel
      : null;
  const resetsAt = plan?.included?.resetsAt ?? plan?.windows[0]?.resetsAt ?? null;
  const resetStamp = resetsAt == null ? null : quotaResetStamp(resetsAt);
  const resetLabel = resetsAt == null ? null : resetStamp ? `Resets ${resetStamp}` : 'Resets soon';
  const tone = plan?.included
    ? quotaTone(worstQuotaRemaining(plan.included))
    : plan?.windows[0]
      ? quotaTone(quotaRemaining(plan.windows[0].percent))
      : null;
  const toneColor =
    tone === 'danger' ? theme.danger : tone === 'warn' ? theme.warning : tone === 'ok' ? theme.success : theme.textGhost;

  return (
    <View style={[styles.wrap, { marginBottom: insetBottom, paddingHorizontal: Spacing.three }]}>
      <View
        accessibilityLabel={title}
        style={[styles.card, { backgroundColor: theme.surface, borderColor: theme.border }]}>
        <View style={styles.header}>
          <View style={styles.brand}>
            <View style={[styles.dot, { backgroundColor: toneColor }]} />
            <Text style={[styles.title, { color: theme.text }]}>{title}</Text>
            {badge ? (
              <Text
                numberOfLines={1}
                style={[styles.badge, { borderColor: theme.border, color: theme.textTertiary }]}>
                {badge}
              </Text>
            ) : null}
          </View>
          <View style={styles.side}>
            {resetLabel ? (
              <Text style={[styles.reset, { color: theme.textTertiary }]}>{resetLabel}</Text>
            ) : null}
            <Pressable
              accessibilityLabel="Refresh quota"
              accessibilityRole="button"
              disabled={quota.isFetching}
              hitSlop={8}
              style={styles.refresh}
              onPress={() => {
                void quota.refetch();
              }}>
              {quota.isFetching ? (
                <ActivityIndicator color={theme.textTertiary} size="small" />
              ) : (
                <PaduIcon name="rotateCw" size={14} tintColor={theme.textTertiary} />
              )}
            </Pressable>
          </View>
        </View>
        {loading ? <Skeleton theme={theme} /> : null}
        {!loading && plan ? <Body error={error} plan={plan} theme={theme} /> : null}
        {!loading && !plan ? (
          <Text numberOfLines={3} style={[styles.error, { color: theme.textSecondary }]}>
            {error ?? "This plan doesn't report quota"}
          </Text>
        ) : null}
      </View>
    </View>
  );
}

function Body({
  plan,
  error,
  theme,
}: {
  plan: PlanUsage;
  error: string | null;
  theme: ReturnType<typeof useTheme>;
}) {
  if (plan.included) {
    const included = plan.included;
    const onDemand =
      showOnDemandHint(included, plan.onDemand) && plan.onDemand ? onDemandText(plan.onDemand) : null;
    return (
      <View style={styles.body}>
        <View style={styles.row}>
          <Text style={[styles.remaining, { color: theme.text }]}>
            {`${formatRemainingPercent(included.usedPercent)} left`}
          </Text>
          <View style={styles.buckets}>
            {included.autoUsedPercent != null ? (
              <Bucket
                label={`Auto ${formatRemainingPercent(included.autoUsedPercent)}`}
                remaining={quotaRemaining(included.autoUsedPercent)}
                theme={theme}
              />
            ) : null}
            {included.autoUsedPercent != null && included.apiUsedPercent != null ? (
              <Text style={{ color: theme.textGhost }}>·</Text>
            ) : null}
            {included.apiUsedPercent != null ? (
              <Bucket
                label={`API ${formatRemainingPercent(included.apiUsedPercent)}`}
                remaining={quotaRemaining(included.apiUsedPercent)}
                theme={theme}
              />
            ) : null}
          </View>
        </View>
        <Track remaining={quotaRemaining(included.usedPercent)} theme={theme} />
        {onDemand || error ? (
          <View style={styles.row}>
            <Text numberOfLines={1} style={[styles.sub, { color: theme.textTertiary, flex: 1 }]}>
              {onDemand ?? ''}
            </Text>
            {error ? <Text style={[styles.sub, { color: theme.textTertiary }]}>Cached</Text> : null}
          </View>
        ) : null}
      </View>
    );
  }

  const window = plan.windows[0];
  if (window) {
    return (
      <View style={styles.body}>
        <Text style={[styles.remaining, { color: theme.text }]}>
          {`${formatRemainingPercent(window.percent)} left`}
        </Text>
        <Track remaining={quotaRemaining(window.percent)} theme={theme} />
      </View>
    );
  }

  return (
    <Text numberOfLines={2} style={[styles.sub, { color: theme.textTertiary }]}>
      {plan.onDemand ? (onDemandText(plan.onDemand) ?? 'No included quota reported') : 'No included quota reported'}
    </Text>
  );
}

function Bucket({
  label,
  remaining,
  theme,
}: {
  label: string;
  remaining: number;
  theme: ReturnType<typeof useTheme>;
}) {
  const tone = quotaTone(remaining);
  const color = tone === 'danger' ? theme.danger : tone === 'warn' ? theme.warning : theme.textTertiary;
  return <Text style={[styles.bucket, { color, fontWeight: tone === 'ok' ? '400' : '600' }]}>{label}</Text>;
}

function Track({ remaining, theme }: { remaining: number; theme: ReturnType<typeof useTheme> }) {
  const tone = quotaTone(remaining);
  const color = tone === 'danger' ? theme.danger : tone === 'warn' ? theme.warning : theme.success;
  return (
    <View style={[styles.track, { backgroundColor: theme.overlayStrong }]}>
      <View
        style={[
          styles.fill,
          { backgroundColor: color, width: `${Math.max(0, Math.min(100, remaining))}%` as `${number}%` },
        ]}
      />
    </View>
  );
}

function Skeleton({ theme }: { theme: ReturnType<typeof useTheme> }) {
  return (
    <View style={styles.body}>
      <View style={[styles.bone, { backgroundColor: theme.overlayStrong, width: 72 }]} />
      <View style={[styles.track, { backgroundColor: theme.overlayStrong }]} />
    </View>
  );
}

function onDemandText(quota: OnDemandQuota): string | null {
  switch (quota.kind) {
    case 'fixed': {
      const limit = quota.limitDollars ?? 0;
      const remaining = quota.remainingDollars ?? Math.max(0, limit - quota.usedDollars);
      return `On-demand ${formatQuotaDollars(remaining)} left / ${formatQuotaDollars(limit)}`;
    }
    case 'unlimited':
      return quota.usedDollars > 0
        ? `On-demand ${formatQuotaDollars(quota.usedDollars)} used (no personal cap)`
        : 'On-demand has no personal cap';
    case 'disabled':
      return quota.usedDollars > 0
        ? `On-demand off (${formatQuotaDollars(quota.usedDollars)} used)`
        : 'On-demand is off';
    default:
      return null;
  }
}

const styles = StyleSheet.create({
  wrap: { paddingBottom: Spacing.two },
  card: {
    borderRadius: Radius.small,
    borderWidth: StyleSheet.hairlineWidth,
    gap: 6,
    paddingHorizontal: 10,
    paddingVertical: 8,
  },
  header: { alignItems: 'center', flexDirection: 'row', justifyContent: 'space-between' },
  brand: { alignItems: 'center', flexDirection: 'row', flexShrink: 1, gap: 6 },
  dot: { borderRadius: 99, height: 6, width: 6 },
  title: { fontSize: 12, fontWeight: '600' },
  badge: {
    borderRadius: 4,
    borderWidth: StyleSheet.hairlineWidth,
    flexShrink: 1,
    fontSize: 10,
    overflow: 'hidden',
    paddingHorizontal: 4,
  },
  side: { alignItems: 'center', flexDirection: 'row', flexShrink: 0, gap: 2 },
  reset: { fontSize: 10.5, fontVariant: ['tabular-nums'] },
  refresh: { alignItems: 'center', height: 44, justifyContent: 'center', width: 44 },
  body: { gap: 6 },
  row: { alignItems: 'center', flexDirection: 'row', justifyContent: 'space-between' },
  remaining: { fontSize: 12 },
  buckets: { alignItems: 'center', flexDirection: 'row', flexShrink: 1, gap: 4 },
  bucket: { fontSize: 10.5 },
  track: { borderRadius: 99, height: 4, overflow: 'hidden' },
  fill: { borderRadius: 99, height: '100%' },
  sub: { fontSize: 10 },
  error: { fontSize: 11 },
  bone: { borderRadius: 4, height: 8 },
});
