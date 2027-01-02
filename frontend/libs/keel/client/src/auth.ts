import { Injectable, inject } from '@angular/core';
import type { Boot, Envelope, Id, MetaPrincipal } from '@globalart/keel/meta';
import { firstValueFrom } from 'rxjs';
import { KeelBoot } from './boot';
import { KeelClient, suEnded } from './client';
import { KeelDescriptors } from './descriptors';

export const AUTH_LOGIN = 'auth.login';
export const AUTH_TOTP_VERIFY = 'auth.totp.verify';
export const AUTH_KEY_REDEEM = 'auth.key.redeem';
export const AUTH_LOGOUT = 'auth.logout';
export const AUTH_SU = 'auth.su';
export const AUTH_SU_EXIT = 'auth.su.exit';
export const KEEL_SETUP_ADMIN = 'keel.setup.admin';
export const AUTH_RESET_REQUEST = 'auth.password.reset.request';
export const AUTH_RESET_CONFIRM = 'auth.password.reset.confirm';
export const AUTH_ADDRESS_VERIFY = 'auth.address.verify';
export const AUTH_METHOD_OFFERED = 'auth.method.offered';
export const AUTH_PROVIDER_START = 'auth.provider.start';
export const AUTH_PROVIDER_FINISH = 'auth.provider.finish';
export const AUTH_PASSKEY_CHALLENGE = 'auth.passkey.challenge';
export const AUTH_PASSKEY_VERIFY = 'auth.passkey.verify';
export const AUTH_IDENTITY_CONFIRM = 'auth.identity.confirm';
export const AUTH_IDENTITY_OVERVIEW = 'auth.identity.overview';
export const AUTH_IDENTITY_LINK = 'auth.identity.link';
export const AUTH_IDENTITY_UNLINK = 'auth.identity.unlink';
export const AUTH_PASSKEY_BEGIN = 'auth.passkey.begin';
export const AUTH_PASSKEY_ADD = 'auth.passkey.add';
export const AUTH_PASSKEY_DELETE = 'auth.passkey.delete';

export interface LoginParams {
  login: string;
  password: string;
  method?: string;
  remember?: boolean;
}

export interface VerifyTotpParams {
  challenge: string;
  code: string;
}

export interface RedeemKeyParams {
  key: string;
  replace?: Id;
}

export interface SuParams {
  principal: Id;
}

export interface SetupAdminParams {
  key: string;
  login: string;
  password: string;
}

export interface SetupCreated {
  id: Id;
  login: string;
}

export interface ResetRequestParams {
  login: string;
}

export interface ResetConfirmParams {
  token: string;
  password: string;
}

export interface ResetDone {
  login: string;
}

export interface VerifyAddressParams {
  token: string;
}

export interface AddressVerified {
  value: string;
}

export interface SignInMethod {
  id: string;
  kind: string;
  name: string;
}

export interface OfferedMethods {
  address?: string | null;
  methods: SignInMethod[];
  passkey: boolean;
  rememberDays?: number;
}

export interface StartProviderParams {
  method: string;
  remember?: boolean;
}

export interface ProviderStarted {
  url: string;
  state: string;
  binder: string;
  expiresAt: string;
}

export interface FinishProviderParams {
  method: string;
  state: string;
  binder: string;
  code: string;
  iss?: string;
}

export interface PasskeyChallengeParams {
  remember?: boolean;
}

export interface PasskeyChallenge {
  challenge: string;
  rpId: string;
  timeout: number;
}

export interface VerifyPasskeyParams {
  id: string;
  clientData: string;
  authenticatorData: string;
  signature: string;
  userHandle: string;
}

export interface IdentityConfirmed {
  method: string;
  name: string;
  label?: string | null;
}

export interface OwnPassword {
  set: boolean;
  changedAt?: string | null;
}

export interface OwnPasskey {
  id: string;
  name: string;
  createdAt: string;
  usable: boolean;
}

export interface OwnPasskeys {
  offered: boolean;
  items: OwnPasskey[];
}

export interface OwnIdentity {
  id: string;
  label?: string | null;
  createdAt: string;
}

export interface OwnMethod extends SignInMethod {
  enabled: boolean;
  trusted: boolean;
  identity?: OwnIdentity | null;
}

export interface IdentityOverview {
  address?: string | null;
  editable: boolean;
  password: OwnPassword;
  passkeys: OwnPasskeys;
  methods: OwnMethod[];
}

export interface OwnerProof {
  current: string;
  code?: string;
}

export interface LinkIdentityParams extends OwnerProof {
  method: string;
}

export interface UnlinkIdentityParams {
  id: string;
}

export interface PasskeyUser {
  id: string;
  name: string;
}

export interface PasskeyCreation {
  challenge: string;
  rpId: string;
  rpName: string;
  user: PasskeyUser;
  algorithms: number[];
  exclude: string[];
  timeout: number;
}

export interface CreatedPasskey {
  id: string;
  clientData: string;
  authenticatorData: string;
}

export interface AddPasskeyParams extends CreatedPasskey {
  name: string;
}

export interface PasskeyAdded {
  id: string;
  name: string;
}

export interface DeletePasskeyParams {
  id: string;
}

export type LoggedIn =
  { state: 'authenticated'; principal: MetaPrincipal } | { state: 'totp'; challenge: string };

export interface Redeemed {
  redirect: string;
  principal: MetaPrincipal;
  issuedBy: Id;
}

export interface LoggedOut {
  revoked: boolean;
}

export interface Delegation {
  principal: MetaPrincipal;
}

@Injectable({ providedIn: 'root' })
export class KeelAuth {
  private readonly client = inject(KeelClient);
  private readonly boot = inject(KeelBoot);
  private readonly descriptors = inject(KeelDescriptors);

  login(params: LoginParams): Promise<Envelope<LoggedIn>> {
    return this.run<LoggedIn>(AUTH_LOGIN, params);
  }

  verifyTotp(params: VerifyTotpParams): Promise<Envelope<LoggedIn>> {
    return this.run<LoggedIn>(AUTH_TOTP_VERIFY, params);
  }

  redeemKey(params: RedeemKeyParams): Promise<Envelope<Redeemed>> {
    return this.run<Redeemed>(AUTH_KEY_REDEEM, params);
  }

  logout(): Promise<Envelope<LoggedOut>> {
    return this.boot.switching(async () => {
      const first = await this.run<LoggedOut>(AUTH_LOGOUT, {});
      return suEnded(first)
        ? this.run<LoggedOut>(AUTH_LOGOUT, {}, () => this.boot.refresh())
        : first;
    });
  }

  su(params: SuParams): Promise<Envelope<Delegation>> {
    return this.run<Delegation>(AUTH_SU, params);
  }

  suExit(): Promise<Envelope<Delegation>> {
    return this.boot.switching(() => this.run<Delegation>(AUTH_SU_EXIT, {}));
  }

  setupAdmin(params: SetupAdminParams): Promise<Envelope<SetupCreated>> {
    return firstValueFrom(this.client.call<SetupCreated>(KEEL_SETUP_ADMIN, params));
  }

  requestReset(params: ResetRequestParams): Promise<Envelope<Record<string, never>>> {
    return firstValueFrom(this.client.call<Record<string, never>>(AUTH_RESET_REQUEST, params));
  }

  confirmReset(params: ResetConfirmParams): Promise<Envelope<ResetDone>> {
    return firstValueFrom(this.client.call<ResetDone>(AUTH_RESET_CONFIRM, params));
  }

  verifyAddress(params: VerifyAddressParams): Promise<Envelope<AddressVerified>> {
    return firstValueFrom(this.client.call<AddressVerified>(AUTH_ADDRESS_VERIFY, params));
  }

  offered(): Promise<Envelope<OfferedMethods>> {
    return firstValueFrom(this.client.call<OfferedMethods>(AUTH_METHOD_OFFERED, {}));
  }

  startProvider(params: StartProviderParams): Promise<Envelope<ProviderStarted>> {
    return firstValueFrom(this.client.call<ProviderStarted>(AUTH_PROVIDER_START, params));
  }

  finishProvider(params: FinishProviderParams): Promise<Envelope<LoggedIn>> {
    return this.run<LoggedIn>(AUTH_PROVIDER_FINISH, params);
  }

  passkeyChallenge(params: PasskeyChallengeParams = {}): Promise<Envelope<PasskeyChallenge>> {
    return firstValueFrom(this.client.call<PasskeyChallenge>(AUTH_PASSKEY_CHALLENGE, params));
  }

  verifyPasskey(params: VerifyPasskeyParams): Promise<Envelope<LoggedIn>> {
    return this.run<LoggedIn>(AUTH_PASSKEY_VERIFY, params);
  }

  confirmIdentity(params: FinishProviderParams): Promise<Envelope<IdentityConfirmed>> {
    return firstValueFrom(this.client.call<IdentityConfirmed>(AUTH_IDENTITY_CONFIRM, params));
  }

  identityOverview(): Promise<Envelope<IdentityOverview>> {
    return firstValueFrom(this.client.call<IdentityOverview>(AUTH_IDENTITY_OVERVIEW, {}));
  }

  linkIdentity(params: LinkIdentityParams): Promise<Envelope<ProviderStarted>> {
    return firstValueFrom(this.client.call<ProviderStarted>(AUTH_IDENTITY_LINK, params));
  }

  unlinkIdentity(params: UnlinkIdentityParams): Promise<Envelope> {
    return firstValueFrom(this.client.call(AUTH_IDENTITY_UNLINK, params));
  }

  beginPasskey(params: OwnerProof): Promise<Envelope<PasskeyCreation>> {
    return firstValueFrom(this.client.call<PasskeyCreation>(AUTH_PASSKEY_BEGIN, params));
  }

  addPasskey(params: AddPasskeyParams): Promise<Envelope<PasskeyAdded>> {
    return firstValueFrom(this.client.call<PasskeyAdded>(AUTH_PASSKEY_ADD, params));
  }

  deletePasskey(params: DeletePasskeyParams): Promise<Envelope> {
    return firstValueFrom(this.client.call(AUTH_PASSKEY_DELETE, params));
  }

  private async run<T>(
    func: string,
    params: unknown,
    reload: () => Promise<Boot> = () => this.boot.load(),
  ): Promise<Envelope<T>> {
    const envelope = await firstValueFrom(this.client.call<T>(func, params));
    if (envelope.ok) {
      this.descriptors.drop();
      await reload();
    }
    return envelope;
  }
}
