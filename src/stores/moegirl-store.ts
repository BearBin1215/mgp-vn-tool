import { create } from 'zustand';
import { listen } from '@tauri-apps/api/event';
import {
  fetchSession,
  loginMoegirl,
  logoutMoegirl,
  MOEGIRL_SESSION_EVENT,
  type MoegirlProfile,
  type MoegirlSessionUpdate,
} from '@/api/moegirl';
import type { ToolErrorShape } from '@/utils/error';

interface MoegirlStore {
  /** 已采纳快照的序号，用于丢弃迟到的旧事件 */
  seq: number;
  /** 当前登录用户名，未登录为空字符串 */
  username: string;
  /** 与当前账号匹配的用户资料，未命中时为 null */
  profile: MoegirlProfile | null;
  /** 会话命令或事件附带的非阻断警告（如凭据清理失败） */
  warning: ToolErrorShape | null;
  /** 服务端确认 Cookie 失效；保留提示直到用户关闭或重新登录 */
  sessionExpired: boolean;
  /**
   * 采纳较新的会话快照
   *
   * 登录、资料更新、退出或失效都会发布递增序号，迟到的旧快照直接丢弃。
   */
  adopt: (update: MoegirlSessionUpdate) => void;
  /** 登录并采纳新会话 */
  login: (username: string, password: string) => Promise<void>;
  /** 退出登录并采纳新会话 */
  logout: () => Promise<void>;
  /** 关闭警告提示 */
  dismissWarning: () => void;
  /** 关闭登录失效提示 */
  dismissSessionExpired: () => void;
}

/** 条目统计与设置页共用的萌百会话状态，资料由 Rust 持久化 */
export const useMoegirlStore = create<MoegirlStore>((set, get) => ({
  seq: 0,
  username: '',
  profile: null,
  warning: null,
  sessionExpired: false,

  adopt: (update) => {
    if (update.session.seq < get().seq) {
      return;
    }
    set({
      seq: update.session.seq,
      username: update.session.username ?? '',
      profile: update.session.profile,
      sessionExpired: get().sessionExpired || update.sessionExpired,
      ...(update.warning ? { warning: update.warning } : {}),
    });
  },

  login: async (username, password) => {
    get().adopt(await loginMoegirl(username, password));
    set({ sessionExpired: false });
  },

  logout: async () => {
    get().adopt(await logoutMoegirl());
    set({ sessionExpired: false });
  },

  dismissWarning: () => set({ warning: null }),
  dismissSessionExpired: () => set({ sessionExpired: false }),
}));

/** 订阅与初始快照完成后才标记，避免订阅失败时无法重试。 */
let initialization: Promise<void> | null = null;
let initialized = false;
const INITIALIZATION_RETRY_DELAY = 5000;

/**
 * 启动时初始化会话状态
 *
 * 先订阅会话事件再读取初始快照，保证启动期间的登录、资料更新等变化不会丢失。
 */
export const initMoegirlSession = () => {
  if (initialized) {
    return Promise.resolve();
  }
  if (!initialization) {
    initialization = (async () => {
      const unlisten = await listen<MoegirlSessionUpdate>(MOEGIRL_SESSION_EVENT, (event) => {
        useMoegirlStore.getState().adopt(event.payload);
      });
      try {
        useMoegirlStore.getState().adopt(await fetchSession());
        initialized = true;
      } catch (error) {
        unlisten();
        throw error;
      }
    })().catch((error: unknown) => {
      console.warn(`初始化萌百会话失败，将在 ${INITIALIZATION_RETRY_DELAY} 毫秒后重试`, error);
      setTimeout(() => {
        void initMoegirlSession();
      }, INITIALIZATION_RETRY_DELAY);
    }).finally(() => {
      initialization = null;
    });
  }
  return initialization;
};
