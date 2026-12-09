import { invoke } from '@tauri-apps/api/core';
import type { ToolErrorShape } from '@/utils/error';

/** 设置页展示的萌百用户资料。 */
export interface MoegirlProfile {
  /** 用户组 */
  groups: string[];
  /** 用户权限 */
  rights: string[];
  /** 显示昵称（未设置时为 null） */
  displayname: string | null;
  /** 昵称标签（未设置时为 null） */
  displaytag: string | null;
}

/** 萌百会话快照 */
export interface MoegirlSession {
  /** 快照序号，登录、资料更新、退出或失效时递增 */
  seq: number;
  /** 当前登录用户名，未登录为 null */
  username: string | null;
  /** 与当前账号匹配的资料缓存，未命中时为 null */
  profile: MoegirlProfile | null;
}

/** 会话命令返回值：快照 + 非阻断警告 */
export interface MoegirlSessionUpdate {
  session: MoegirlSession;
  /** 非阻断警告（如凭据清理失败），展示时经 formatError 翻译 */
  warning?: ToolErrorShape;
  /** 服务端确认当前账号的登录 Cookie 已失效 */
  sessionExpired: boolean;
}

/** 会话事件名，须与 Rust `SESSION_EVENT` 保持一致 */
export const MOEGIRL_SESSION_EVENT = 'moegirl-session';

/** 读取当前会话快照；已登录但缺少资料时后端会异步补取 */
export const fetchSession = (): Promise<MoegirlSessionUpdate> =>
  invoke<MoegirlSessionUpdate>('moegirl_session');

/** 登录萌百并返回新会话 */
export const loginMoegirl = (username: string, password: string): Promise<MoegirlSessionUpdate> =>
  invoke<MoegirlSessionUpdate>('moegirl_login', { username, password });

/** 退出登录并返回已退出的会话 */
export const logoutMoegirl = (): Promise<MoegirlSessionUpdate> =>
  invoke<MoegirlSessionUpdate>('moegirl_logout');

/** R-18作品声优索引中的一条红链 */
export interface CvIndexEntry {
  /** 模板中的显示名（声优名） */
  name: string;
  /** 链接指向的条目标题（已解码） */
  title: string;
}

/** 解析 `{{R-18作品声优索引}}` 中的红链，返回声优显示名与条目标题 */
export const queryCvIndex = (): Promise<CvIndexEntry[]> =>
  invoke<CvIndexEntry[]>('moegirl_query_cv_index');
