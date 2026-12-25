import {
  HttpClient,
  HttpErrorResponse,
  HttpHeaders,
  HttpParams,
  type HttpResponse,
} from '@angular/common/http';
import { Injectable, inject, signal, type Signal } from '@angular/core';
import type {
  Boot,
  CallError,
  Descriptor,
  Envelope,
  HomePayload,
  HomeQuery,
  LogLine,
  Messages,
} from '@globalart/keel/meta';
import { PhxGlobalProgressService } from '@globalart/phoenix-ui';
import {
  Observable,
  Subject,
  catchError,
  from,
  map,
  of,
  retry,
  switchMap,
  tap,
  throwError,
} from 'rxjs';
import { CONTENT_DISPOSITION, downloadUrl, filenameOf, type DownloadResult } from './download';
import { tracked } from './progress';
import { KEEL_EVENT_SOURCE } from './source';
import { openStream } from './stream';
import { isTaskRef } from './tasks';
import { JSON_TYPE, multipartOf, uploadUrl, type UploadFiles } from './upload';

export const API_PREFIX = '/api/v1';
export const REQUEST_ID_HEADER = 'X-Keel-Request-Id';
export const META_VERSION_HEADER = 'X-Keel-Meta-Version';
export const IDEMPOTENT_REPLAY_HEADER = 'X-Keel-Idempotent-Replay';
export const IDEMPOTENCY_KEY_HEADER = 'Idempotency-Key';
export const LANG_PARAM = 'lang';
export const HOME_QUERY_PARAM = 'q';
export const UNAUTHENTICATED_KEY = 'keel.error.unauthenticated';
export const SU_ENDED_KEY = 'auth.error.su_ended';

const IF_NONE_MATCH = 'If-None-Match';
const CONTENT_TYPE = 'Content-Type';
const ETAG = 'ETag';
const AUTHORIZATION = 'Authorization';
const UNAUTHENTICATED = 401;
const FORBIDDEN = 403;
const NOT_MODIFIED = 304;

export interface CallOptions {
  idempotencyKey?: string;
  requestId?: string;
  bearer?: string;
}

export interface Fetched<T> {
  body: T;
  etag: string | null;
}

export interface Catalogue {
  lang: string;
  messages: Messages;
}

export class KeelCallError extends Error {
  constructor(readonly error: CallError) {
    super(`${error.code}: ${error.key}`);
    this.name = 'KeelCallError';
  }
}

export abstract class KeelClient {
  abstract readonly lastRequestId: Signal<string | null>;
  abstract readonly replayed: Signal<boolean>;
  abstract readonly metaVersion: Signal<string | null>;
  abstract readonly metaChanged: Observable<string>;
  abstract readonly unauthenticated: Observable<void>;

  abstract invalidateMeta(version: string | null): void;

  abstract call<T = unknown>(
    func: string,
    params?: unknown,
    options?: CallOptions,
  ): Observable<Envelope<T>>;

  abstract download(func: string, params?: unknown): Observable<DownloadResult>;

  abstract stream(func: string, params?: unknown): Observable<LogLine>;

  abstract upload<T = unknown>(
    func: string,
    params: unknown,
    files: UploadFiles,
    options?: CallOptions,
  ): Observable<Envelope<T>>;

  abstract boot(etag?: string | null): Observable<Fetched<Boot> | null>;

  abstract home(query?: HomeQuery): Observable<HomePayload>;

  abstract descriptor(func: string): Observable<Descriptor>;

  abstract descriptors(): Observable<Descriptor[]>;

  abstract catalogue(lang: string, etag?: string | null): Observable<Fetched<Catalogue> | null>;
}

export function isEnvelope(value: unknown): value is Envelope {
  return (
    typeof value === 'object' &&
    value !== null &&
    typeof (value as { ok?: unknown }).ok === 'boolean'
  );
}

export function requestIdOf(envelope: Envelope): string | null {
  return (envelope.ok ? envelope.meta.requestId : envelope.error.requestId) ?? null;
}

export function callHeaders(options: CallOptions): HttpHeaders {
  let headers = new HttpHeaders();
  if (options.idempotencyKey !== undefined) {
    headers = headers.set(IDEMPOTENCY_KEY_HEADER, options.idempotencyKey);
  }
  if (options.requestId !== undefined) {
    headers = headers.set(REQUEST_ID_HEADER, options.requestId);
  }
  if (options.bearer !== undefined) {
    headers = headers.set(AUTHORIZATION, `Bearer ${options.bearer}`);
  }
  return headers;
}

export function keyedOptions(func: Descriptor | null, idempotencyKey: string): CallOptions {
  return func?.mode === 'write' ? { idempotencyKey } : {};
}

export function sessionExpired(body: unknown): boolean {
  return !isEnvelope(body) || body.ok || body.error.key === UNAUTHENTICATED_KEY;
}

export function suEnded(body: unknown): boolean {
  return isEnvelope(body) && !body.ok && body.error.key === SU_ENDED_KEY;
}

function isNetworkFailure(error: unknown): boolean {
  return error instanceof HttpErrorResponse && error.status === 0;
}

function parsed(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return undefined;
  }
}

function bodyOf<T>(response: HttpResponse<T>): T {
  if (response.body === null) {
    throw new TypeError(`${response.url ?? 'the request'} answered no body`);
  }
  return response.body;
}

@Injectable({ providedIn: 'root' })
export class KeelHttpClient extends KeelClient {
  private readonly http = inject(HttpClient);
  private readonly progress = inject(PhxGlobalProgressService);
  private readonly source = inject(KEEL_EVENT_SOURCE);
  private readonly requestId = signal<string | null>(null);
  private readonly replay = signal(false);
  private readonly version = signal<string | null>(null);
  private readonly metaChanges = new Subject<string>();
  private readonly bursts = new Subject<void>();
  private armed = true;

  readonly lastRequestId = this.requestId.asReadonly();
  readonly replayed = this.replay.asReadonly();
  readonly metaVersion = this.version.asReadonly();
  readonly metaChanged = this.metaChanges.asObservable();
  readonly unauthenticated = this.bursts.asObservable();

  invalidateMeta(version: string | null): void {
    const next = version ?? this.version();
    if (next === null) {
      return;
    }
    this.version.set(next);
    this.metaChanges.next(next);
  }

  call<T = unknown>(
    func: string,
    params: unknown = {},
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
    const url = `${API_PREFIX}/call/${encodeURIComponent(func)}`;
    return this.http
      .post<Envelope<T>>(url, params ?? {}, { headers: callHeaders(options), observe: 'response' })
      .pipe(
        retry({
          count: 1,
          delay: (error: unknown) =>
            options.idempotencyKey !== undefined && isNetworkFailure(error)
              ? of(0)
              : throwError(() => error),
        }),
        map((response) =>
          this.settle<T>(response.headers, response.status, bodyOf(response), func),
        ),
        catchError((error: unknown) => {
          if (error instanceof HttpErrorResponse && isEnvelope(error.error)) {
            return of(this.settle<T>(error.headers, error.status, error.error, func));
          }
          return throwError(() => error);
        }),
        tracked(this.progress),
      );
  }

  download(func: string, params: unknown = {}): Observable<DownloadResult> {
    return this.http
      .post(downloadUrl(func), params ?? {}, { observe: 'response', responseType: 'blob' })
      .pipe(
        switchMap((response): Observable<DownloadResult> => {
          const blob = bodyOf(response);
          if (!isJson(response.headers.get(CONTENT_TYPE))) {
            this.observe(response.headers, response.status);
            return of<DownloadResult>({
              ok: true,
              file: { blob, filename: filenameOf(response.headers.get(CONTENT_DISPOSITION)) },
            });
          }
          return from(blob.text()).pipe(
            map((text): DownloadResult => {
              const body = parsed(text);
              this.observe(response.headers, response.status, body);
              if (!isEnvelope(body)) {
                throw new TypeError(`${func} answered JSON other than a call envelope`);
              }
              if (!body.ok) {
                return { ok: false, error: body.error };
              }
              if (!isTaskRef(body.data)) {
                throw new TypeError(`${func} answered an envelope without a task`);
              }
              return { ok: true, task: body.data };
            }),
          );
        }),
        catchError((error: unknown) => {
          if (!(error instanceof HttpErrorResponse) || !(error.error instanceof Blob)) {
            return throwError(() => error);
          }
          return from(error.error.text()).pipe(
            switchMap((text) => {
              const body = parsed(text);
              this.observe(error.headers, error.status, body);
              return isEnvelope(body) && !body.ok
                ? of<DownloadResult>({ ok: false, error: body.error })
                : throwError(() => error);
            }),
          );
        }),
        tracked(this.progress),
      );
  }

  stream(func: string, params: unknown = {}): Observable<LogLine> {
    return openStream(this.source, func, params, () => this.invalidateMeta(null));
  }

  upload<T = unknown>(
    func: string,
    params: unknown,
    files: UploadFiles,
    options: CallOptions = {},
  ): Observable<Envelope<T>> {
    return this.http
      .post<Envelope<T>>(uploadUrl(func), multipartOf(params, files), {
        headers: callHeaders(options),
        observe: 'response',
      })
      .pipe(
        map((response) =>
          this.settle<T>(response.headers, response.status, bodyOf(response), func),
        ),
        catchError((error: unknown) => {
          if (error instanceof HttpErrorResponse && isEnvelope(error.error)) {
            return of(this.settle<T>(error.headers, error.status, error.error, func));
          }
          return throwError(() => error);
        }),
        tracked(this.progress),
      );
  }

  boot(etag: string | null = null): Observable<Fetched<Boot> | null> {
    return this.get<Boot>(`${API_PREFIX}/boot`, etag).pipe(
      tap((fetched) => {
        if (fetched !== null) {
          this.version.set(fetched.body.meta);
        }
      }),
    );
  }

  home(query: HomeQuery = {}): Observable<HomePayload> {
    const params =
      Object.keys(query).length === 0
        ? undefined
        : new HttpParams().set(HOME_QUERY_PARAM, JSON.stringify(query));
    return this.http.get<HomePayload>(`${API_PREFIX}/home`, { params, observe: 'response' }).pipe(
      map((response) => {
        this.observe(response.headers, response.status);
        this.watch(response.headers.get(META_VERSION_HEADER));
        return bodyOf(response);
      }),
      catchError((error: unknown) => {
        if (error instanceof HttpErrorResponse) {
          this.observe(error.headers, error.status, error.error);
          this.watch(error.headers.get(META_VERSION_HEADER));
          const body: unknown = error.error;
          if (isEnvelope(body) && !body.ok) {
            return throwError(() => new KeelCallError(body.error));
          }
        }
        return throwError(() => error);
      }),
      tracked(this.progress),
    );
  }

  descriptor(func: string): Observable<Descriptor> {
    return this.body<Descriptor>(`${API_PREFIX}/functions/${encodeURIComponent(func)}`);
  }

  descriptors(): Observable<Descriptor[]> {
    return this.body<Descriptor[]>(`${API_PREFIX}/functions`);
  }

  catalogue(lang: string, etag: string | null = null): Observable<Fetched<Catalogue> | null> {
    const params = new HttpParams().set(LANG_PARAM, lang);
    return this.get<Envelope<Catalogue>>(`${API_PREFIX}/i18n`, etag, params).pipe(
      map((fetched) => {
        if (fetched === null) {
          return null;
        }
        if (!fetched.body.ok) {
          throw new KeelCallError(fetched.body.error);
        }
        return { body: fetched.body.data, etag: fetched.etag };
      }),
    );
  }

  private body<T>(url: string): Observable<T> {
    return this.get<T>(url, null).pipe(
      map((fetched) => {
        if (fetched === null) {
          throw new TypeError(`${url} answered not modified without a version to match`);
        }
        return fetched.body;
      }),
    );
  }

  private get<T>(
    url: string,
    etag: string | null,
    params?: HttpParams,
  ): Observable<Fetched<T> | null> {
    let headers = new HttpHeaders();
    if (etag !== null) {
      headers = headers.set(IF_NONE_MATCH, etag);
    }
    return this.http.get<T>(url, { headers, params, observe: 'response' }).pipe(
      map((response) => {
        this.observe(response.headers, response.status);
        return { body: bodyOf(response), etag: response.headers.get(ETAG) };
      }),
      catchError((error: unknown) => {
        if (error instanceof HttpErrorResponse) {
          this.observe(error.headers, error.status, error.error);
          if (error.status === NOT_MODIFIED) {
            return of(null);
          }
          const body: unknown = error.error;
          if (isEnvelope(body) && !body.ok) {
            return throwError(() => new KeelCallError(body.error));
          }
        }
        return throwError(() => error);
      }),
    );
  }

  private settle<T>(
    headers: HttpHeaders,
    status: number,
    body: unknown,
    func: string,
  ): Envelope<T> {
    this.observe(headers, status, body);
    if (!isEnvelope(body)) {
      throw new TypeError(`${func} answered something other than a call envelope`);
    }
    const envelope = body as Envelope<T>;
    if (headers.get(REQUEST_ID_HEADER) === null) {
      this.requestId.set(requestIdOf(envelope));
    }
    this.replay.set(headers.has(IDEMPOTENT_REPLAY_HEADER));
    this.watch(headers.get(META_VERSION_HEADER));
    return envelope;
  }

  private observe(headers: HttpHeaders, status: number, body?: unknown): void {
    const requestId = headers.get(REQUEST_ID_HEADER);
    if (requestId !== null) {
      this.requestId.set(requestId);
    }
    if (status === UNAUTHENTICATED) {
      if (this.armed && sessionExpired(body)) {
        this.armed = false;
        this.bursts.next();
      }
    } else if (status === FORBIDDEN && suEnded(body)) {
      this.invalidateMeta(null);
    } else if (status >= 200 && status < 300) {
      this.armed = true;
    }
  }

  private watch(version: string | null): void {
    if (version === null) {
      return;
    }
    const known = this.version();
    if (known === version) {
      return;
    }
    this.version.set(version);
    if (known !== null) {
      this.metaChanges.next(version);
    }
  }
}

function isJson(contentType: string | null): boolean {
  return contentType !== null && contentType.split(';')[0].trim().toLowerCase() === JSON_TYPE;
}
