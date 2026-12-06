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
}

/** 条目统计与设置页共用的萌百会话状态，资料由 Rust 持久化 */
export const useMoegirlStore = create<MoegirlStore>((set, get) => ({
  seq: 0,
  username: '',
  profile: null,
  warning: null,

  adopt: (update) => {
    if (update.session.seq < get().seq) {
      return;
    }
    set({
      seq: update.session.seq,
      username: update.session.username ?? '',
      profile: update.session.profile,
      ...(update.warning ? { warning: update.warning } : {}),
    });
  },

  login: async (username, password) => {
    get().adopt(await loginMoegirl(username, password));
  },

  logout: async () => {
    get().adopt(await logoutMoegirl());
  },

  dismissWarning: () => set({ warning: null }),
}));

/** 是否已订阅会话事件，避免重复初始化 */
let initialized = false;

/**
 * 启动时初始化会话状态
 *
 * 先订阅会话事件再读取初始快照，保证启动期间的登录、资料更新等变化不会丢失。
 */
export const initMoegirlSession = async () => {
  if (initialized) {
    return;
  }
  initialized = true;
  await listen<MoegirlSessionUpdate>(MOEGIRL_SESSION_EVENT, (event) => {
    useMoegirlStore.getState().adopt(event.payload);
  });
  useMoegirlStore.getState().adopt(await fetchSession());
};
