import { invoke } from '@tauri-apps/api/core';

/** VNDB producer 搜索结果项 */
export interface VndbProducerSearchResult {
  /** 纯数字 id（如 "24"） */
  id: string;
  name: string;
  /** 原文（假名等）名称，无则 null */
  original: string | null;
  /** 别名 */
  aliases: string[];
  /** producer 类型：co(会社)/in(个人)/ng(同人团体) */
  type: string | null;
}

/** 按名称搜索 VNDB producer，返回最多 10 个匹配项 */
export function searchVndbProducers(keyword: string) {
  return invoke<VndbProducerSearchResult[]>('search_vndb_producers', { keyword });
}
