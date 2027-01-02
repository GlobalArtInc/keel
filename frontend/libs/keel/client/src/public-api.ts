export {
  API_PREFIX,
  HOME_QUERY_PARAM,
  IDEMPOTENCY_KEY_HEADER,
  IDEMPOTENT_REPLAY_HEADER,
  KeelCallError,
  KeelClient,
  KeelHttpClient,
  LANG_PARAM,
  META_VERSION_HEADER,
  REQUEST_ID_HEADER,
  SU_ENDED_KEY,
  UNAUTHENTICATED_KEY,
  callHeaders,
  isEnvelope,
  keyedOptions,
  requestIdOf,
  sessionExpired,
} from './client';
export type { CallOptions, Catalogue, Fetched } from './client';
export { KeelBoot } from './boot';
export { KeelDescriptors } from './descriptors';
export { KeelI18n } from './i18n';
export {
  AUTH_ADDRESS_VERIFY,
  AUTH_IDENTITY_CONFIRM,
  AUTH_IDENTITY_LINK,
  AUTH_IDENTITY_OVERVIEW,
  AUTH_IDENTITY_UNLINK,
  AUTH_KEY_REDEEM,
  AUTH_LOGIN,
  AUTH_LOGOUT,
  AUTH_METHOD_OFFERED,
  AUTH_PASSKEY_ADD,
  AUTH_PASSKEY_BEGIN,
  AUTH_PASSKEY_CHALLENGE,
  AUTH_PASSKEY_DELETE,
  AUTH_PASSKEY_VERIFY,
  AUTH_PROVIDER_FINISH,
  AUTH_PROVIDER_START,
  AUTH_RESET_CONFIRM,
  AUTH_RESET_REQUEST,
  AUTH_SU,
  AUTH_SU_EXIT,
  AUTH_TOTP_VERIFY,
  KEEL_SETUP_ADMIN,
  KeelAuth,
} from './auth';
export type {
  AddPasskeyParams,
  AddressVerified,
  CreatedPasskey,
  Delegation,
  DeletePasskeyParams,
  FinishProviderParams,
  IdentityConfirmed,
  IdentityOverview,
  LinkIdentityParams,
  LoggedIn,
  LoggedOut,
  LoginParams,
  OfferedMethods,
  OwnerProof,
  OwnIdentity,
  OwnMethod,
  OwnPasskey,
  OwnPasskeys,
  OwnPassword,
  PasskeyAdded,
  PasskeyChallenge,
  PasskeyChallengeParams,
  PasskeyCreation,
  PasskeyUser,
  ProviderStarted,
  Redeemed,
  RedeemKeyParams,
  ResetConfirmParams,
  ResetDone,
  ResetRequestParams,
  SetupAdminParams,
  SetupCreated,
  SignInMethod,
  StartProviderParams,
  SuParams,
  UnlinkIdentityParams,
  VerifyAddressParams,
  VerifyPasskeyParams,
  VerifyTotpParams,
} from './auth';
export { listFetch, toListQuery } from './list';
export type { KeelListFetch, Scope, Totals } from './list';
export { DEFAULT_LOCALE, KeelDates, UTC } from './dates';
export {
  AFTER_PARAM,
  DATA_INVALIDATE,
  KEEL_EVENTS_PATH,
  KeelEvents,
  MAX_BACKOFF_MS,
  META_INVALIDATE,
  MIN_BACKOFF_MS,
  NOTIFICATION,
  TASK_PROGRESS,
  isEvent,
  isMetaInvalidate,
  isNotificationFrame,
  isTaskProgress,
} from './events';
export type { EventsPhase, EventsState, MetaInvalidate } from './events';
export { KEEL_EVENT_SOURCE } from './source';
export type { EventSourceFactory, EventSourceLike } from './source';
export { tracked } from './progress';
export { RAW_PREFIX, downloadUrl, filenameOf } from './download';
export type { DownloadResult, DownloadedFile } from './download';
export { JSON_TYPE, PARAMS_PART, multipartOf, uploadUrl } from './upload';
export type { UploadFiles } from './upload';
export {
  ACTIVE_STATES,
  TASK_CANCEL,
  TASK_GET,
  TASK_LIST,
  isActive,
  isCancellable,
  isDownloadRef,
  isTaskRef,
  recentTasks,
} from './tasks';
export type { TaskDetail, TaskRow, TaskTitle } from './tasks';
export {
  KeelNotifications,
  MESSAGE_CLEAR,
  MESSAGE_LIST,
  MESSAGE_MARK,
  mayCall,
  noteOf,
  problemKeyOf,
  recentMessages,
} from './notifications';
export type { Note } from './notifications';
export { KeelProblems, PROBLEM_LIST, countsByKey, openProblems } from './problems';
export type { Problem, Severity } from './problems';
export {
  EXPECT_WINDOW_MS,
  KEEL_READY_PROBE,
  KeelRestart,
  LOSS_DELAY_MS,
  PROBE_INTERVAL_MS,
  PROBE_TIMEOUT_MS,
  READY_PATH,
  STALL_MS,
  announcesRestart,
} from './restart';
export type { ReadyProbe } from './restart';
export { KEEL_WEB_SOCKET } from './socket';
export type { WebSocketFactory } from './socket';
export { KeelPipe, KeelPipes, PIPE_PROTOCOL } from './pipes';
export type { PipeOptions, PipePhase, PipeState } from './pipes';
export { KeelToastService } from './toasts';
export { provideKeelClient } from './provide';

export const KEEL_CLIENT_VERSION = '0.8.0-rc.100';
