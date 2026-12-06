import { invoke } from '@tauri-apps/api/core';
import type { ToolErrorShape } from '@/utils/error';
import { invokeWithPreview, type PreviewHandlers } from './preview';

/** VNDB 作品表格的字段。 */
export interface VndbWork {
  original_title: string;
  chinese_title: string | null;
  date: string | null;
  /** VN id（如 "v32269"） */
  id: string;
}

interface CompanySummary {
  id: number;
  name: string;
  aliases: string[];
  official_website: string | null;
}

/** Bangumi 单部作品信息 */
export interface BangumiWork {
  name: string;
  name_cn: string | null;
  date: string | null;
}

/** 会社概要和作品表格。 */
export interface CompanyData {
  vndb: CompanySummary;
  bangumi: CompanySummary | null;
  galgames: VndbWork[];
  anime: BangumiWork[];
  music: BangumiWork[];
  book: BangumiWork[];
}

/** 会社匹配存疑信息，由用户确认是否继续 */
interface CompanyMismatch {
  vndb: string;
  bgm: string;
}

/** 会社生成结果 */
interface CompanyResult {
  data: CompanyData;
  wikitext: string;
  warnings: ToolErrorShape[];
  mismatch?: CompanyMismatch;
}

/** 批评空间创作者参与单部作品的记录（出演/音乐） */
export interface GameRecord {
  /** 担当区分：1=主要，2=次要，3=其他 */
  shubetuDetail: string;
  /** 参与详情，例如声优配音角色名或歌曲名 */
  shubetuDetailName: string;
  gameName: string;
  sellDay: string;
  model: string;
}

/** 游戏关联（Fan Disk / 追加篇 / 重制版） */
export interface GameConnection {
  kind: 'fandisk' | 'apend' | 'remake';
  subjectGameName: string;
  objectGameName: string;
}

/** 声优页的出演、音乐和作品关联表格。 */
export interface CvTables {
  acting: GameRecord[];
  music: GameRecord[];
  gameConnections: GameConnection[];
}

/** 角色内链补齐前的预览。 */
type CvPreview = {
  wikitext: string;
  data: CvTables;
};

/** 批评空间作品移植版信息 */
export interface WorkTransplant {
  sellday: string;
  brand: string;
  /** 平台显示名（由 Rust 平台定义生成） */
  platformLabel: string;
}

/** 批评空间作品 STAFF/CAST 记录 */
export interface StaffRecord {
  shubetu: string;
  shubetuDetail: string;
  shubetuDetailName: string;
  name: string;
}

/** 作品生成页展示的批评空间记录。 */
export interface WorkTables {
  transplants: WorkTransplant[];
  sequels: string[];
  staff: StaffRecord[];
}

interface WorkPreview {
  wikitext: string;
  data?: WorkTables;
}

/** 生成最终结果 */
interface GenerationResult {
  wikitext: string;
  warnings: ToolErrorShape[];
}

/** 生成会社条目 */
export const generateCompany = (
  producerId: number,
  bangumiPersonId: number | null,
): Promise<CompanyResult> =>
  invoke<CompanyResult>('generate_company', { producerId, bangumiPersonId });

/** 生成声优条目 */
export const generateCv = (
  creatorId: number,
  handlers: PreviewHandlers<CvTables>,
): Promise<GenerationResult> =>
  invokeWithPreview<CvPreview, GenerationResult>('generate_cv', { creatorId }, handlers);

/** 生成作品条目 */
export const generateWork = (
  workId: number,
  articleName: string,
  handlers: PreviewHandlers<WorkTables>,
): Promise<GenerationResult> =>
  invokeWithPreview<WorkPreview, GenerationResult>('generate_work', { workId, articleName }, handlers);
