import { invoke } from '@tauri-apps/api/core';
import { createLocalizedError, isToolError, type ToolErrorShape } from '@/utils/error';

/** 后端统一响应包装；失败时 response 为结构化错误 */
export interface ErogamescapeResponse<T> {
  statusCode: string;
  result: 'success' | 'fail';
  response: T | ToolErrorShape;
}

/** 批评空间连通性检测 */
export const checkConnectivity = (): Promise<ErogamescapeResponse<string>> =>
  invoke<ErogamescapeResponse<string>>('check_connectivity');

/** 处理后端批评空间响应；结构化错误原样抛出，由 formatError 按当前界面语言展示 */
export function unwrap<T>(res: ErogamescapeResponse<T>): T {
  if (res.result === 'fail') {
    if (isToolError(res.response)) {
      throw res.response;
    }
    if (res.response) {
      throw new Error(String(res.response));
    }
    throw createLocalizedError('ero_unknown_failure', '批评空间请求失败');
  }
  return res.response as T;
}

/** 批评空间创作者搜索结果 */
export interface CreatorSearchResult {
  /** 创作者 id（后端按字符串返回） */
  id: string;
  name: string;
  /** 出演作品数量 */
  voiceCount: string | null;
  /** 音乐作品数量 */
  musicCount: string | null;
}

/** 批评空间作品（游戏）搜索结果 */
export interface GameSearchResult {
  /** 作品 id（后端按字符串返回） */
  id: string;
  /** 游戏名（gamelist.gamename） */
  gamename: string;
  /** 发售日期（gamelist.sellday） */
  sellday: string;
  /** 制作组织名（brandlist.brandname） */
  brandname: string | null;
  /** 默认条目名（半角 !? 已转全角） */
  defaultTitle: string;
  /** 日期状态：known / pending（待定）/ unknown（未知） */
  dateStatus: 'known' | 'pending' | 'unknown';
}

/** 根据关键词搜索创作者 */
export async function searchCreators(keyword: string) {
  const res = await invoke<ErogamescapeResponse<CreatorSearchResult[]>>('search_creators', { keyword });
  return unwrap(res);
}

/** 根据关键词搜索作品 */
export async function searchGames(keyword: string): Promise<GameSearchResult[]> {
  const res = await invoke<ErogamescapeResponse<GameSearchResult[]>>('search_games', { keyword });
  return unwrap(res);
}
