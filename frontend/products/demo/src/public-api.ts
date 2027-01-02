export { DEMO_ID, DEMO_VIEWS, provideKeelDemo } from './demo';
export { NoteTagCloudComponent } from './tag-cloud/tag-cloud.component';
export type { CloudState } from './tag-cloud/tag-cloud.component';
export {
  CLOUD_PAGE_SIZE,
  MAX_SIZE,
  MIN_SIZE,
  NOTE_LIST,
  TAG_EMPTY_KEY,
  TAG_LIST,
  isTagCount,
  loadTags,
  sizeOf,
  sized,
} from './tag-cloud/cloud';
export type { SizedTag, TagCount } from './tag-cloud/cloud';

export const KEEL_DEMO_VERSION = '0.8.0-rc.102';
