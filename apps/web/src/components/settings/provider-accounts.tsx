import { useQuery, useQueryClient } from '@tanstack/react-query'
import type { ProviderAccount, ProviderAccountOperation, ProviderKind } from '@padu/client'
import { useState } from 'react'
import { toast } from 'sonner'
import { daemonKeys, runProviderAccountOperation } from '@/lib/daemon-api'
import { useDaemon } from '@/lib/daemon-context'
import { useI18n } from '@/lib/i18n'
import { useRuntime } from '@/lib/runtime-context'
import { cn } from '@/lib/utils'
import { errorMessage } from './shared'

const BUTTON_CLASS =
  'h-[24px] shrink-0 rounded-[6px] border border-input px-2 text-[10.5px] text-[var(--text-secondary)] outline-none hover:bg-accent focus-visible:ring-1 focus-visible:ring-ring disabled:opacity-60'

export function ProviderAccounts({
  provider,
  binaryOverride,
}: {
  provider: ProviderKind
  binaryOverride: string | null
}) {
  const { t } = useI18n()
  const { client, config } = useDaemon()
  const { releaseProviderRuntimes } = useRuntime()
  const queryClient = useQueryClient()
  const [signingIn, setSigningIn] = useState<string | null>(null)
  const [pendingRemoval, setPendingRemoval] = useState<string | null>(null)
  const queryKey = daemonKeys.providerAccounts(config?.address ?? 'disconnected')
  const accounts = useQuery({
    queryKey,
    queryFn: () => runProviderAccountOperation(client!, { kind: 'list' }, null),
    enabled: Boolean(client && config),
    retry: false,
  })

  /** Send one operation; `restarts` when it changes whose credentials run. */
  async function run(operation: ProviderAccountOperation, restarts: boolean) {
    if (!client || !config) return
    try {
      const next = await runProviderAccountOperation(client, operation, binaryOverride)
      queryClient.setQueryData(queryKey, next)
      if (!restarts) return
      await releaseProviderRuntimes(provider)
      await queryClient.invalidateQueries({
        queryKey: daemonKeys.planUsage(config.address, provider),
      })
      await queryClient.invalidateQueries({ queryKey: daemonKeys.providers(config.address) })
    } catch (error) {
      toast.error(t('providers.account_failed', { error: errorMessage(error) }))
    }
  }

  const own = (accounts.data ?? []).filter((account) => account.provider === provider)
  let number = 0

  function row(account: ProviderAccount) {
    const id = account.id ?? null
    const key = id ?? 'default'
    if (id) number += 1
    const name = account.email
      ?? (id ? t('providers.account_numbered', { number }) : t('providers.account_default'))
    const status = signingIn === key
      ? t('providers.account_signing_in')
      : account.signedIn
        ? t('providers.account_signed_in')
        : t('providers.account_signed_out')
    return (
      <div className="flex flex-wrap items-center gap-2" key={key}>
        <span className="min-w-0 truncate text-[11px] text-[var(--text-secondary)]" title={name}>
          {name}
        </span>
        <span className="flex-1 text-[10px] text-[var(--text-ghost)]">
          {account.active ? `${t('providers.account_active')} · ${status}` : status}
        </span>
        {!account.active && (account.signedIn || !id) && (
          <button
            className={BUTTON_CLASS}
            type="button"
            onClick={() => void run({ kind: 'activate', provider, accountId: id }, true)}
          >
            {t('providers.account_use')}
          </button>
        )}
        {!account.signedIn && (
          <>
            <button
              className={BUTTON_CLASS}
              disabled={signingIn === key}
              type="button"
              onClick={async () => {
                setSigningIn(key)
                await run({ kind: 'signIn', provider, accountId: id }, account.active)
                setSigningIn((current) => (current === key ? null : current))
              }}
            >
              {t('providers.account_sign_in')}
            </button>
            <button
              className={BUTTON_CLASS}
              type="button"
              onClick={() => {
                void navigator.clipboard
                  .writeText(account.signInCommand)
                  .catch((error) => toast.error(errorMessage(error)))
              }}
            >
              {t('providers.account_copy_command')}
            </button>
          </>
        )}
        {id && !account.active && (
          // Removing deletes the stored login, so it takes a second press.
          <button
            className={cn(BUTTON_CLASS, 'text-destructive')}
            type="button"
            onClick={() => {
              if (pendingRemoval !== id) {
                setPendingRemoval(id)
                return
              }
              setPendingRemoval(null)
              void run({ kind: 'remove', accountId: id }, false)
            }}
          >
            {pendingRemoval === id ? t('providers.account_confirm_remove') : t('common.remove')}
          </button>
        )}
      </div>
    )
  }

  return (
    <div className="flex flex-col gap-1.5 pt-1">
      <p className="text-[11px] font-medium">{t('providers.accounts')}</p>
      {own.map(row)}
      <button
        className={cn(BUTTON_CLASS, 'self-start')}
        type="button"
        onClick={() => void run({ kind: 'add', provider }, false)}
      >
        {t('providers.account_add')}
      </button>
    </div>
  )
}
