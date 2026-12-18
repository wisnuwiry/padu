import { useQuery, useQueryClient } from '@tanstack/react-query'
import type { OnDemandQuota, PlanUsage, ProviderKind } from '@padu/client'
import {
  formatQuotaDollars,
  formatRemainingPercent,
  quotaRemaining,
  quotaResetStamp,
  quotaTone,
  showOnDemandHint,
  supportsAccountQuota,
  worstQuotaRemaining,
} from '@padu/client'
import { daemonKeys, fetchPlanUsage } from '@/lib/daemon-api'
import { useDaemon } from '@/lib/daemon-context'
import { useDaemonSettings } from '@/hooks/use-daemon-data'
import { useI18n } from '@/lib/i18n'
import { cn } from '@/lib/utils'
import { PaduIcon } from '@/components/padu-icon'

const ACCOUNT_QUOTA_STALE_MS = 120_000

export function QuotaCard({ provider }: { provider: ProviderKind }) {
  const { t } = useI18n()
  const { client, config } = useDaemon()
  const settings = useDaemonSettings()
  const queryClient = useQueryClient()
  const address = config?.address ?? 'disconnected'
  const enabled = supportsAccountQuota(provider) && Boolean(client && config && settings.data)
  const quota = useQuery({
    queryKey: daemonKeys.planUsage(address, provider),
    queryFn: async () => {
      const sibling: ProviderKind = provider === 'cursor' ? 'grok' : 'cursor'
      const ownKey = daemonKeys.planUsage(address, provider)
      const siblingKey = daemonKeys.planUsage(address, sibling)
      const cached = queryClient.getQueryData<PlanUsage>(siblingKey)
      const siblingUpdatedAt = queryClient.getQueryState(siblingKey)?.dataUpdatedAt ?? 0
      const ownUpdatedAt = queryClient.getQueryState(ownKey)?.dataUpdatedAt ?? 0
      // Reuse the sibling only for the first snapshot. A later interval or a
      // manual refresh must hit the network; returning the sibling every time
      // would refresh both timestamps and never fetch again.
      if (
        ownUpdatedAt === 0
        && cached?.included
        && Date.now() - siblingUpdatedAt < ACCOUNT_QUOTA_STALE_MS
      ) {
        return cached
      }
      const usage = await fetchPlanUsage(client!, provider, settings.data!, null)
      if (usage?.included) queryClient.setQueryData(siblingKey, usage)
      return usage
    },
    enabled,
    staleTime: ACCOUNT_QUOTA_STALE_MS,
    refetchInterval: ACCOUNT_QUOTA_STALE_MS,
    refetchIntervalInBackground: false,
    retry: false,
  })

  if (!supportsAccountQuota(provider)) return null

  const plan = quota.data ?? null
  const error = quota.error instanceof Error ? quota.error.message : quota.error ? String(quota.error) : null
  const loading = !plan && !error && (quota.isFetching || settings.isLoading)
  const legacy = Boolean(plan && !plan.included && plan.windows.length > 0)
  const title = legacy ? 'Grok' : 'Cursor'
  const badge = plan?.planLabel && plan.planLabel.toLowerCase() !== 'cursor' && plan.planLabel !== title
    ? plan.planLabel
    : null
  const resetsAt = plan?.included?.resetsAt ?? plan?.windows[0]?.resetsAt ?? null
  const resetStamp = resetsAt == null ? null : quotaResetStamp(resetsAt)
  const resetLabel = resetsAt == null
    ? null
    : resetStamp
      ? t('usage.quota_resets_short', { when: resetStamp })
      : t('usage.resets_soon')
  const tone = plan?.included
    ? quotaTone(worstQuotaRemaining(plan.included))
    : plan?.windows[0]
      ? quotaTone(quotaRemaining(plan.windows[0].percent))
      : null

  return (
    <div className="shrink-0 px-2.5 pb-2">
      <section
        aria-label={title}
        className="flex flex-col gap-1.5 rounded-[8px] border border-sidebar-border bg-background px-2.5 py-1.5 text-[11px]"
      >
        <div className="flex min-w-0 items-center justify-between gap-1.5">
          <div className="flex min-w-0 items-center gap-1.5">
            <span
              aria-hidden="true"
              className={cn(
                'size-1.5 shrink-0 rounded-full',
                tone === 'danger' && 'bg-destructive',
                tone === 'warn' && 'bg-[var(--warning)]',
                tone === 'ok' && 'bg-[var(--success)]',
                !tone && 'bg-[var(--text-tertiary)]',
              )}
            />
            <span className="shrink-0 font-semibold text-foreground">{title}</span>
            {badge && (
              <span className="min-w-0 truncate rounded border border-sidebar-border bg-sidebar-accent px-1 text-[10px] text-[var(--text-tertiary)]">
                {badge}
              </span>
            )}
          </div>
          <div className="flex shrink-0 items-center gap-0.5">
            {resetLabel && (
              <span className="tabular-nums text-[10.5px] text-[var(--text-tertiary)]">{resetLabel}</span>
            )}
            <button
              type="button"
              aria-label={t('usage.quota_refresh')}
              title={t('usage.quota_refresh')}
              disabled={quota.isFetching}
              className="grid size-[26px] place-items-center rounded-[6px] text-[var(--text-tertiary)] outline-none hover:bg-sidebar-accent focus-visible:ring-1 focus-visible:ring-ring disabled:cursor-default"
              onClick={() => {
                void quota.refetch()
              }}
            >
              <PaduIcon className={cn('size-3', quota.isFetching && 'motion-safe:animate-spin')} name="rotateCw" />
            </button>
          </div>
        </div>
        {loading && <QuotaSkeleton />}
        {!loading && plan && <QuotaBody error={error} plan={plan} t={t} />}
        {!loading && !plan && (
          <p className="line-clamp-3 text-[var(--text-secondary)]" title={error ?? undefined}>
            {error ?? t('usage.quota_unavailable')}
          </p>
        )}
      </section>
    </div>
  )
}

function QuotaBody({
  plan,
  error,
  t,
}: {
  plan: PlanUsage
  error: string | null
  t: (key: string, params?: Record<string, string | number>) => string
}) {
  if (plan.included) {
    const included = plan.included
    const total = quotaRemaining(included.usedPercent)
    const onDemand = showOnDemandHint(included, plan.onDemand) && plan.onDemand
      ? onDemandText(plan.onDemand, t)
      : null
    return (
      <div className="flex flex-col gap-1.5">
        <div className="flex min-w-0 items-center justify-between gap-1.5">
          <span className="shrink-0 text-foreground">
            {t('usage.quota_remaining', { percent: formatRemainingPercent(included.usedPercent) })}
          </span>
          <span className="flex min-w-0 items-center gap-1 truncate text-[10.5px] text-[var(--text-tertiary)]">
            {included.autoUsedPercent != null && (
              <Bucket label={t('usage.quota_auto', { percent: formatRemainingPercent(included.autoUsedPercent) })} remaining={quotaRemaining(included.autoUsedPercent)} />
            )}
            {included.autoUsedPercent != null && included.apiUsedPercent != null && <span>·</span>}
            {included.apiUsedPercent != null && (
              <Bucket label={t('usage.quota_api', { percent: formatRemainingPercent(included.apiUsedPercent) })} remaining={quotaRemaining(included.apiUsedPercent)} />
            )}
          </span>
        </div>
        <QuotaTrack remaining={total} />
        {(onDemand || error) && (
          <div className="flex items-center justify-between gap-1.5 text-[10px] text-[var(--text-tertiary)]">
            <span className="min-w-0 truncate">{onDemand ?? ''}</span>
            {error && <span className="shrink-0">{t('usage.quota_cached')}</span>}
          </div>
        )}
      </div>
    )
  }

  const window = plan.windows[0]
  if (window) {
    return (
      <div className="flex flex-col gap-1.5">
        <span className="text-foreground">
          {t('usage.quota_remaining', { percent: formatRemainingPercent(window.percent) })}
        </span>
        <QuotaTrack remaining={quotaRemaining(window.percent)} />
      </div>
    )
  }

  const summary = plan.onDemand ? onDemandText(plan.onDemand, t) : null
  return (
    <p className="truncate text-[var(--text-tertiary)]">
      {summary ?? t('usage.quota_no_included')}
    </p>
  )
}

function Bucket({ label, remaining }: { label: string; remaining: number }) {
  const tone = quotaTone(remaining)
  return (
    <span
      className={cn(
        'shrink-0',
        tone === 'danger' && 'font-semibold text-destructive',
        tone === 'warn' && 'font-semibold text-[var(--warning)]',
      )}
    >
      {label}
    </span>
  )
}

function QuotaTrack({ remaining }: { remaining: number }) {
  const tone = quotaTone(remaining)
  return (
    <div className="h-1 overflow-hidden rounded-full bg-sidebar-accent">
      <div
        className={cn(
          'h-full rounded-full',
          tone === 'danger' && 'bg-destructive',
          tone === 'warn' && 'bg-[var(--warning)]',
          tone === 'ok' && 'bg-[var(--success)]',
        )}
        style={{ width: `${Math.max(0, Math.min(100, remaining))}%` }}
      />
    </div>
  )
}

function QuotaSkeleton() {
  return (
    <div className="flex flex-col gap-1.5">
      <div className="h-2 w-16 rounded bg-sidebar-accent" />
      <div className="h-1 rounded-full bg-sidebar-accent" />
    </div>
  )
}

function onDemandText(
  quota: OnDemandQuota,
  t: (key: string, params?: Record<string, string | number>) => string,
): string | null {
  switch (quota.kind) {
    case 'fixed': {
      const limit = quota.limitDollars ?? 0
      const remaining = quota.remainingDollars ?? Math.max(0, limit - quota.usedDollars)
      return t('usage.quota_on_demand_remaining', {
        remaining: formatQuotaDollars(remaining),
        limit: formatQuotaDollars(limit),
      })
    }
    case 'unlimited':
      return quota.usedDollars > 0
        ? t('usage.quota_on_demand_unlimited_used', { used: formatQuotaDollars(quota.usedDollars) })
        : t('usage.quota_on_demand_unlimited')
    case 'disabled':
      return quota.usedDollars > 0
        ? t('usage.quota_on_demand_disabled_used', { used: formatQuotaDollars(quota.usedDollars) })
        : t('usage.quota_on_demand_disabled')
    default:
      return null
  }
}
