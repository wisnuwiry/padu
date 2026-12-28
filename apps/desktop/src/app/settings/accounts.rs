//! The account list inside an expanded Claude Code or Codex provider row.

use super::*;
use crate::ui::button::{Button, ButtonRole, ButtonStyle};
use padu_client::accounts::{ProviderAccount, ProviderAccountOperation};

/// Longer than the daemon's own sign-in deadline, so its answer arrives first.
const ACCOUNT_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(11 * 60);

pub(crate) fn provider_supports_accounts(provider: ProviderKind) -> bool {
    matches!(provider, ProviderKind::Claude | ProviderKind::Codex)
}

impl Padu {
    pub(super) fn render_provider_accounts(
        &self,
        kind: ProviderKind,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut list = div().mt(px(6.0)).flex().flex_col().gap(px(5.0)).child(
            div()
                .text_size(sp(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.text)
                .child(tr!("providers.accounts")),
        );
        let mut number = 1;
        for account in self
            .provider_accounts
            .iter()
            .filter(|account| account.provider == kind)
        {
            let name = match (&account.email, account.id) {
                (Some(email), _) => email.clone(),
                (None, None) => tr!("providers.account_default"),
                (None, Some(_)) => tr!("providers.account_numbered", number = number),
            };
            if account.id.is_some() {
                number += 1;
            }
            list = list.child(self.render_provider_account(account, name, theme, cx));
        }
        list.child(
            div().flex().child(
                Button::new(
                    SharedString::from(format!("account-add-{}", kind.id())),
                    tr!("providers.account_add"),
                )
                .button_style(ButtonStyle::Ghost)
                .on_press(cx.listener(move |this, _, _, cx| {
                    this.run_account_operation(
                        ProviderAccountOperation::Add { provider: kind },
                        cx,
                    );
                })),
            ),
        )
    }

    fn render_provider_account(
        &self,
        account: &ProviderAccount,
        name: String,
        theme: &Theme,
        cx: &mut Context<Self>,
    ) -> Div {
        let provider = account.provider;
        let id = account.id;
        let key = id.map_or_else(|| format!("default-{}", provider.id()), |id| id.to_string());
        let signing_in = self.signing_in_account == Some((provider, id));
        let mut status = if signing_in {
            tr!("providers.account_signing_in")
        } else if account.signed_in {
            tr!("providers.account_signed_in")
        } else {
            tr!("providers.account_signed_out")
        };
        if account.active {
            status = format!("{} · {status}", tr!("providers.account_active"));
        }

        let mut row = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_size(sp(12.5))
                    .text_color(theme.text_secondary)
                    .child(SharedString::from(name)),
            )
            .child(
                div()
                    .flex_1()
                    .text_size(sp(12.5))
                    .text_color(theme.text_ghost)
                    .child(SharedString::from(status)),
            );
        if !account.active && (account.signed_in || id.is_none()) {
            row = row.child(
                Button::new(
                    SharedString::from(format!("account-use-{key}")),
                    tr!("providers.account_use"),
                )
                .button_style(ButtonStyle::Ghost)
                .on_press(cx.listener(move |this, _, _, cx| {
                    this.run_account_operation(
                        ProviderAccountOperation::Activate {
                            provider,
                            account_id: id,
                        },
                        cx,
                    );
                })),
            );
        }
        if !account.signed_in {
            let command = account.sign_in_command.clone();
            row = row
                .child(
                    Button::new(
                        SharedString::from(format!("account-sign-in-{key}")),
                        tr!("providers.account_sign_in"),
                    )
                    .button_style(ButtonStyle::Ghost)
                    .on_press(cx.listener(move |this, _, _, cx| {
                        this.run_account_operation(
                            ProviderAccountOperation::SignIn {
                                provider,
                                account_id: id,
                            },
                            cx,
                        );
                    })),
                )
                .child(
                    Button::new(
                        SharedString::from(format!("account-copy-{key}")),
                        tr!("providers.account_copy_command"),
                    )
                    .button_style(ButtonStyle::Ghost)
                    .on_press(cx.listener(move |_, _, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(command.clone()));
                    })),
                );
        }
        if let Some(id) = id.filter(|_| !account.active) {
            // Removing deletes the stored login, so it takes a second press.
            let confirming = self.account_pending_removal == Some(id);
            row = row.child(
                Button::new(
                    SharedString::from(format!("account-remove-{key}")),
                    if confirming {
                        tr!("providers.account_confirm_remove")
                    } else {
                        tr!("common.remove")
                    },
                )
                .button_style(ButtonStyle::Ghost)
                .role(ButtonRole::Destructive)
                .on_press(cx.listener(move |this, _, _, cx| {
                    if this.account_pending_removal == Some(id) {
                        this.account_pending_removal = None;
                        this.run_account_operation(
                            ProviderAccountOperation::Remove { account_id: id },
                            cx,
                        );
                    } else {
                        this.account_pending_removal = Some(id);
                        cx.notify();
                    }
                })),
            );
        }
        row
    }

    /// Send one account operation to the daemon and adopt the list it returns.
    pub(crate) fn run_account_operation(
        &mut self,
        operation: ProviderAccountOperation,
        cx: &mut Context<Self>,
    ) {
        let signing_in = match &operation {
            ProviderAccountOperation::SignIn {
                provider,
                account_id,
            } => Some((*provider, *account_id)),
            _ => None,
        };
        if signing_in.is_some() {
            self.signing_in_account = signing_in;
            cx.notify();
        }
        // Which provider's processes must restart under different credentials.
        let switched = match &operation {
            ProviderAccountOperation::Activate { provider, .. } => Some(*provider),
            ProviderAccountOperation::SignIn {
                provider,
                account_id,
            } => self
                .provider_accounts
                .iter()
                .any(|account| {
                    account.active && account.provider == *provider && account.id == *account_id
                })
                .then_some(*provider),
            _ => None,
        };
        let binary_override = signing_in
            .and_then(|(provider, _)| self.state.provider_binary_overrides.get(&provider).cloned());
        let daemon = self.daemon.client();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    daemon.request_with_timeout(
                        uuid::Uuid::nil(),
                        uuid::Uuid::nil(),
                        padu_client::Command::ProviderAccounts {
                            operation,
                            binary_override,
                        },
                        ACCOUNT_REQUEST_TIMEOUT,
                    )
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if signing_in.is_some() && this.signing_in_account == signing_in {
                    this.signing_in_account = None;
                }
                match result {
                    Ok(padu_client::ResponsePayload::ProviderAccounts { accounts }) => {
                        this.provider_accounts = accounts;
                        if let Some(provider) = switched {
                            this.restart_after_account_change(provider, cx);
                        }
                    }
                    Ok(_) => this.show_toast(tr!(
                        "providers.account_failed",
                        error = "unexpected daemon response"
                    )),
                    Err(error) => {
                        this.show_toast(tr!("providers.account_failed", error = error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Running processes keep the credentials they started with. Idle ones are
    /// closed now, busy ones before their next prompt.
    fn restart_after_account_change(&mut self, provider: ProviderKind, cx: &mut Context<Self>) {
        let live = self
            .state
            .sessions
            .iter()
            .filter(|session| {
                session.provider == provider && self.runtimes.contains_key(&session.id)
            })
            .map(|session| (session.id, session.status.is_busy()))
            .collect::<Vec<_>>();
        for (session_id, busy) in live {
            if busy {
                self.stale_account_runtimes.insert(session_id);
            } else {
                self.reset_session_runtime(session_id);
            }
        }
        self.plan_usage.remove(&provider);
        self.plan_usage_error.remove(&provider);
        self.plan_usage_checked_at.remove(&provider);
        self.plan_usage_stale.insert(provider);
        self.maybe_refresh_plan_usage(cx);
        self.refresh_provider_detection(Some(provider), cx);
    }
}
