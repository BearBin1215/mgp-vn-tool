import { create } from 'zustand';
import { invoke } from '@tauri-apps/api/core';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { Store } from '@tauri-apps/plugin-store';
import { DEFAULT_USER_AGENT, DEFAULT_FEISHU_APP_ID } from '@/utils/constants';
import { isErogamescapeUrl, type ErogamescapeUrl, type MoegirlHost } from '@/lib/types';
import { changeUiLanguage, detectSystemUiLanguage, isUiLanguage, type UiLanguage } from '@/i18n';

export type ColorMode = 'light' | 'dark';

/** 应用设置状态 */
interface SettingsStore {
  /** 当前颜色模式 */
  colorMode: ColorMode;
  setColorMode: (mode: ColorMode) => void;
  /** 界面语言 */
  uiLanguage: UiLanguage;
  setUiLanguage: (lang: UiLanguage) => void;
  /** 界面字体（CSS font-family 值） */
  uiFont: string;
  setUiFont: (font: string) => void;
  /** 代码块字体（CSS font-family 值） */
  codeFont: string;
  setCodeFont: (font: string) => void;
  /** 背景图片文件路径，空字符串表示未设置 */
  backgroundImage: string;
  setBackgroundImage: (path: string) => void;
  /** 背景图片透明度（0-100，数值越大背景图片越透明） */
  backgroundImageTransparency: number;
  /** persist 为 false 时仅更新内存状态用于实时预览，不写入持久化存储 */
  setBackgroundImageTransparency: (value: number, persist?: boolean) => void;
  /** 萌娘百科 API 域名前缀 */
  moegirlApiHost: MoegirlHost;
  setMoegirlApiHost: (host: MoegirlHost) => void;
  /** 萌娘百科跳转域名前缀（'same' 表示与请求域名一致） */
  moegirlJumpHost: MoegirlHost | 'same';
  setMoegirlJumpHost: (host: MoegirlHost | 'same') => void;
  /** 萌娘百科请求 User-Agent */
  moegirlUserAgent: string;
  setMoegirlUserAgent: (ua: string) => void;
  /** 批评空间主机地址 */
  erogamescapeUrl: ErogamescapeUrl;
  setErogamescapeHost: (host: ErogamescapeUrl) => void;
  /** 批评空间镜像站凭证 */
  erogamescapeCredentials: ErogamescapeCredentials;
  setErogamescapeCredentials: (credentials: ErogamescapeCredentials) => Promise<void>;
  /** 批评空间请求超时时长（秒） */
  erogamescapeTimeout: number;
  setErogamescapeTimeout: (seconds: number) => void;
  /** Bangumi 请求超时时长（秒） */
  bangumiTimeout: number;
  setBangumiTimeout: (seconds: number) => void;
  /** Bangumi 请求重试次数 */
  bangumiRetries: number;
  setBangumiRetries: (n: number) => void;
  /** Bangumi 请求重试间隔（毫秒） */
  bangumiRetryDelay: number;
  setBangumiRetryDelay: (ms: number) => void;
  /** 萌娘百科请求重试次数 */
  moegirlRetries: number;
  setMoegirlRetries: (n: number) => void;
  /** 萌娘百科请求重试间隔（毫秒） */
  moegirlRetryDelay: number;
  setMoegirlRetryDelay: (ms: number) => void;
  /** 萌娘百科请求超时时长（秒） */
  moegirlTimeout: number;
  setMoegirlTimeout: (seconds: number) => void;
  /** Galgame 统计表应用 App ID */
  feishuStatsTableAppId: string;
  setFeishuStatsTableAppId: (id: string) => void;
  /** Galgame 统计表应用 App Secret */
  feishuStatsTableAppSecret: string;
  setFeishuStatsTableAppSecret: (secret: string) => void;
  /** 条目统计页每页条数 */
  articlePageSize: number;
  setArticlePageSize: (size: number) => void;
}

const storePromise = invoke<string>('settings_store_path').then((path) => Store.load(path));

interface ErogamescapeCredentials {
  username: string;
  password: string;
}

const isErogamescapeCredentials = (value: unknown): value is ErogamescapeCredentials =>
  typeof value === 'object' && value !== null
  && 'username' in value && typeof value.username === 'string'
  && 'password' in value && typeof value.password === 'string';

/** 将设置写入 Tauri store 并保存。 */
const persistSetting = async (key: string, value: unknown): Promise<void> => {
  const store = await storePromise;
  await store.set(key, value);
  await store.save();
};

/**
 * 读取界面语言
 *
 * 已保存过则尊重用户选择；从未保存过（如首次启动）时向后端查询系统语言，并立即写入持久化存储，
 * 使下次启动的窗口标题等依赖持久化语言的逻辑无需再次探测。
 */
const readUiLanguage = async (saved: unknown): Promise<UiLanguage> => {
  if (isUiLanguage(saved)) {
    return saved;
  }
  const detected = await detectSystemUiLanguage();
  await persistSetting('uiLanguage', detected);
  return detected;
};

/** 检查值是否为有限数字。 */
const isFiniteNumber = (value: unknown): value is number => typeof value === 'number' && Number.isFinite(value);
/** 检查值是否为非空字符串。 */
const isNonEmptyString = (value: unknown): value is string => typeof value === 'string' && value.length > 0;

/** 批评空间默认地址 */
const DEFAULT_EROGAMESCAPE_URL: ErogamescapeUrl = 'http://erogamescape.dyndns.org/~ap2/ero/toukei_kaiseki';

/**
 * 归一化批评空间地址
 *
 * 历史版本存储的地址可能带尾斜杠，裁剪后匹配白名单；无法匹配时回退默认值。
 */
const normalizeErogamescapeUrl = (value: string): ErogamescapeUrl => {
  const trimmed = value.replace(/\/+$/, '') as ErogamescapeUrl;
  return isErogamescapeUrl(trimmed) ? trimmed : DEFAULT_EROGAMESCAPE_URL;
};

/** 应用设置 store，持久化到 Tauri store */
export const useSettingsStore = create<SettingsStore>((set) => ({
  colorMode: 'light',
  uiLanguage: 'zh-CN',
  feishuStatsTableAppId: DEFAULT_FEISHU_APP_ID,
  feishuStatsTableAppSecret: '',
  articlePageSize: 100,
  backgroundImage: '',
  setBackgroundImage: async (path) => {
    await persistSetting('backgroundImage', path);
    set({ backgroundImage: path });
  },
  backgroundImageTransparency: 90,
  setBackgroundImageTransparency: async (value, persist = true) => {
    if (persist) {
      await persistSetting('backgroundImageTransparency', value);
    }
    set({ backgroundImageTransparency: value });
  },
  setColorMode: async (mode) => {
    await persistSetting('colorMode', mode);
    await getCurrentWindow().setTheme(mode);
    set({ colorMode: mode });
  },

  setUiLanguage: async (lang) => {
    await persistSetting('uiLanguage', lang);
    await changeUiLanguage(lang);
    set({ uiLanguage: lang });
  },

  uiFont: '',
  setUiFont: async (font) => {
    await persistSetting('uiFont', font);
    set({ uiFont: font });
  },

  codeFont: '',
  setCodeFont: async (font) => {
    await persistSetting('codeFont', font);
    set({ codeFont: font });
  },

  erogamescapeUrl: DEFAULT_EROGAMESCAPE_URL,
  setErogamescapeHost: async (host) => {
    await persistSetting('erogamescapeUrl', host);
    set({ erogamescapeUrl: host });
  },
  erogamescapeCredentials: { username: '', password: '' },
  setErogamescapeCredentials: async (credentials) => {
    const store = await storePromise;
    const key = 'erogamescapeCredentials';
    const previous = await store.get(key);
    await store.set(key, credentials);
    try {
      await store.save();
    } catch (error) {
      if (previous === undefined) {
        await store.delete(key);
      } else {
        await store.set(key, previous);
      }
      throw error;
    }
    set({ erogamescapeCredentials: credentials });
  },
  erogamescapeTimeout: 30,
  setErogamescapeTimeout: async (seconds) => {
    await persistSetting('erogamescapeTimeout', seconds);
    set({ erogamescapeTimeout: seconds });
  },

  bangumiTimeout: 30,
  setBangumiTimeout: async (seconds) => {
    await persistSetting('bangumiTimeout', seconds);
    set({ bangumiTimeout: seconds });
  },

  bangumiRetries: 2,
  setBangumiRetries: async (n) => {
    await persistSetting('bangumiRetries', n);
    set({ bangumiRetries: n });
  },

  bangumiRetryDelay: 1000,
  setBangumiRetryDelay: async (ms) => {
    await persistSetting('bangumiRetryDelay', ms);
    set({ bangumiRetryDelay: ms });
  },

  moegirlApiHost: 'mzh.moegirl.org.cn',
  setMoegirlApiHost: async (host) => {
    await persistSetting('moegirlApiHost', host);
    set({ moegirlApiHost: host });
  },

  moegirlJumpHost: 'same',
  setMoegirlJumpHost: async (host) => {
    await persistSetting('moegirlJumpHost', host);
    set({ moegirlJumpHost: host });
  },

  moegirlUserAgent: DEFAULT_USER_AGENT,
  setMoegirlUserAgent: async (ua) => {
    await persistSetting('moegirlUserAgent', ua);
    set({ moegirlUserAgent: ua });
  },

  moegirlRetries: 1,
  setMoegirlRetries: async (n) => {
    await persistSetting('moegirlRetries', n);
    set({ moegirlRetries: n });
  },

  moegirlRetryDelay: 1000,
  setMoegirlRetryDelay: async (ms) => {
    await persistSetting('moegirlRetryDelay', ms);
    set({ moegirlRetryDelay: ms });
  },

  moegirlTimeout: 30,
  setMoegirlTimeout: async (seconds) => {
    await persistSetting('moegirlTimeout', seconds);
    set({ moegirlTimeout: seconds });
  },

  setFeishuStatsTableAppId: async (id) => {
    await persistSetting('feishuStatsTableAppId', id);
    set({ feishuStatsTableAppId: id });
  },

  setFeishuStatsTableAppSecret: async (secret) => {
    await persistSetting('feishuStatsTableAppSecret', secret);
    set({ feishuStatsTableAppSecret: secret });
  },

  setArticlePageSize: async (size) => {
    await persistSetting('articlePageSize', size);
    set({ articlePageSize: size });
  },
}));

/** 从 Tauri store 加载保存的设置并更新 zustand store */
export const initSettings = async () => {
  const store = await storePromise;
  const settings = Object.fromEntries<unknown>(await store.entries());
  const read = <T>(key: string, fallback: T, isValid: (value: unknown) => boolean): T => {
    const saved = settings[key];
    return isValid(saved) ? saved as T : fallback;
  };
  // 已保存的独立账号和密码字段仍可读取。
  const credentials = isErogamescapeCredentials(settings.erogamescapeCredentials)
    ? settings.erogamescapeCredentials
    : {
      username: read('erogamescapeUsername', '', isNonEmptyString),
      password: read('erogamescapePassword', '', isNonEmptyString),
    };
  useSettingsStore.setState({
    colorMode: read<ColorMode>('colorMode', 'light', (value) => value === 'light' || value === 'dark'),
    uiLanguage: await readUiLanguage(settings.uiLanguage),
    uiFont: read('uiFont', '', isNonEmptyString),
    codeFont: read('codeFont', '', isNonEmptyString),
    backgroundImage: read('backgroundImage', '', isNonEmptyString),
    backgroundImageTransparency: read('backgroundImageTransparency', 90, isFiniteNumber),
    erogamescapeUrl: normalizeErogamescapeUrl(read('erogamescapeUrl', DEFAULT_EROGAMESCAPE_URL, isNonEmptyString)),
    erogamescapeTimeout: read('erogamescapeTimeout', 30, isFiniteNumber),
    bangumiTimeout: read('bangumiTimeout', 30, isFiniteNumber),
    bangumiRetries: read('bangumiRetries', 2, isFiniteNumber),
    bangumiRetryDelay: read('bangumiRetryDelay', 1000, isFiniteNumber),
    erogamescapeCredentials: credentials,
    moegirlApiHost: read<MoegirlHost>('moegirlApiHost', 'mzh.moegirl.org.cn', isNonEmptyString),
    moegirlJumpHost: read<MoegirlHost | 'same'>('moegirlJumpHost', 'same', isNonEmptyString),
    feishuStatsTableAppId: read('feishuStatsTableAppId', DEFAULT_FEISHU_APP_ID, isNonEmptyString),
    feishuStatsTableAppSecret: read('feishuStatsTableAppSecret', '', isNonEmptyString),
    articlePageSize: read('articlePageSize', 100, isFiniteNumber),
    moegirlUserAgent: read('moegirlUserAgent', DEFAULT_USER_AGENT, isNonEmptyString),
    moegirlRetries: read('moegirlRetries', 1, isFiniteNumber),
    moegirlRetryDelay: read('moegirlRetryDelay', 1000, isFiniteNumber),
    moegirlTimeout: read('moegirlTimeout', 30, isFiniteNumber),
  });
};
