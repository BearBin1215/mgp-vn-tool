import { invoke } from '@tauri-apps/api/core';

/** Bangumi 人物搜索结果项 */
export interface BangumiPersonSearchResult {
  id: number;
  name: string;
}

/** 按名称搜索 Bangumi producer（career 固定为 producer） */
export function searchBangumiPersons(keyword: string) {
  return invoke<BangumiPersonSearchResult[]>('search_bangumi_persons', { keyword });
}
