export { MAIN_PAGE, buildForm } from './model';
export type {
  FormControls,
  FormField,
  FormMode,
  FormNote,
  FormOptions,
  FormPage,
  KeelForm,
} from './model';
export { CONTROLS, mapControl } from './mapping';
export { MATRIX_FILTER_ROWS, matrixShapeOf, rowsOf, splitFindings, submittedRows } from './matrix';
export type {
  MatrixColumn,
  MatrixFindings,
  MatrixRow,
  MatrixRowFinding,
  MatrixShape,
} from './matrix';
export type { ControlMapping, FieldSchema, InputType, ListColumn, PhxControl } from './mapping';
export { applyConditions, contextOf, holds } from './conditions';
export type { ConditionScope } from './conditions';
export {
  FINDINGS,
  REQUIRED_CODE,
  REQUIRED_KEY,
  fieldValidator,
  findingsOf,
  isEmptyValue,
  isFileList,
  validateField,
} from './validators';
export type { FieldRule } from './validators';
export { defsOf, isObject, propertiesOf, resolveSchema } from './schema';
export type { JsonObject, ResolvedSchema } from './schema';
export { KEEL_WIDGETS, injectKeelWidgets, provideKeelWidgets, widgetOf } from './widgets';
export type { KeelWidget } from './widgets';
export { OPTIONS_LIMIT, RemoteOptions, isIconName, optionsQuery, toSelectOption } from './options';
export type { OptionsScope } from './options';
export { OptionsSwitch } from './options-by';
export type { SwitchedSelect } from './options-by';
export { FILE_TOO_LARGE_KEY, RemoteUpload, uploadShapeOf } from './upload';
export type { UploadFailure, UploadNotice, UploadShape, UploadState } from './upload';
export {
  RECOMPUTE_DEBOUNCE_MS,
  applyAnswer,
  bindRecompute,
  recomputeBody,
  recomputeFields,
} from './recompute';
export type { RecomputeAnswer, RecomputeRequest } from './recompute';
export {
  SAVED_BEFORE_KEY,
  applyCallError,
  applyFieldErrors,
  clearFieldErrors,
  fieldOf,
  rootOf,
  toldError,
} from './errors';
export type { FieldFallback } from './errors';
export {
  bodyOf,
  filesOf,
  isFileField,
  isUpload,
  markAllTouched,
  newIdempotencyKey,
  submitForm,
  unreachable,
} from './submit';
export type { Saved } from './submit';
export { loadForm, loadValues } from './load';
export type { LoadOptions } from './load';
export { saveFile } from './save';
export { declaresOnce, onceOf } from './once';
export type { OnceRow } from './once';
export { NOTICE_LINES, NOTICE_MORE_KEY, noticeOf, tellNotice } from './notice';
export { KeelFormComponent, SAVE_KEY } from './form.component';
export { KeelFindingsComponent, VALIDATION_KEY, bannerEntryOf } from './findings.component';
export type { BannerEntry } from './findings.component';
export type { MatrixColumnLabel, MatrixRowError } from './matrix.component';
export { KeelPageComponent } from './page.component';
export { KeelNoteBodyComponent } from './note-body.component';
export {
  CHOICES_KEY,
  CUT_KEY,
  KeelFieldComponent,
  UPLOADED_KEY,
  UPLOADING_KEY,
  UPLOAD_KEY,
} from './field.component';
export { KeelOnceComponent, ONCE_TITLE_KEY } from './once.component';

export const KEEL_FORMS_VERSION = '0.8.0-rc.102';
