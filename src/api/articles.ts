import { invoke } from '@tauri-apps/api/core';
import type { ToolErrorShape } from '@/utils/error';

/** 统计表展示的条目资料。 */
export interface Article {
  ja: string;
  title: string;
  brand: string;
  releaseDate: string;
  creationDate: string;
  categories: string[];
  redirect?: string;
  redirects?: string[];
}

/** 页面身份或创建日期存疑时，候选需要手动勾选。 */
export interface UpdateCandidate extends Omit<Article, 'redirect' | 'redirects'> {
  needsReview: boolean;
}

/** 飞书列表及最近一次保存时间。 */
interface ArticleList {
  articles: Article[];
  updatedAt: string;
}

interface RefreshResult {
  snapshot: ArticleList;
  warnings: ToolErrorShape[];
}

interface CheckResult extends RefreshResult {
  candidates: UpdateCandidate[];
  detectionFailed?: ToolErrorShape;
}

/** 用户在审核弹窗确认的字段。 */
export interface AppendRow {
  originalName: string;
  title: string;
  brand: string;
  releaseDate: string;
  creationDate: string;
}

type AppendResult = {
  status: 'written';
  written: string[];
  snapshot?: ArticleList;
  warnings: ToolErrorShape[];
} | {
  status: 'failed' | 'unknown';
  failure: ToolErrorShape;
};

export interface AppendVerification {
  matched: string[];
  missing: string[];
  conflicts: string[];
}

/** 读取离线缓存。 */
export const loadArticles = () => invoke<ArticleList>('load_articles');

/** 刷新飞书列表和萌百资料。 */
export const refreshArticles = () => invoke<RefreshResult>('refresh_articles');

/** 检查新增条目和待审核候选。 */
export const checkNewArticles = () => invoke<CheckResult>('check_new_articles');

/** 向飞书追加确认后的条目。 */
export const appendArticles = (rows: AppendRow[]) => invoke<AppendResult>('append_articles', { rows });

/** 用飞书表格的当前内容核对上次提交。 */
export const verifyArticleAppend = (rows: AppendRow[]) =>
  invoke<AppendVerification>('verify_article_append', { rows });
