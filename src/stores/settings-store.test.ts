import { beforeEach, describe, expect, it, vi } from 'vitest';
import { initSettings, useSettingsStore } from './settings-store';

const tauri = vi.hoisted(() => ({
  invoke: vi.fn().mockResolvedValue('settings.json'),
  store: {
    entries: vi.fn(),
    get: vi.fn(),
    set: vi.fn(),
    save: vi.fn(),
    delete: vi.fn(),
  },
}));

vi.mock('@tauri-apps/api/core', () => ({ invoke: tauri.invoke }));
vi.mock('@tauri-apps/plugin-store', () => ({
  Store: { load: () => Promise.resolve(tauri.store) },
}));

describe('设置存储', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    tauri.store.entries.mockResolvedValue([['uiLanguage', 'zh-TW']]);
  });

  it('启动时批量读取设置，并兼容旧凭证字段', async () => {
    tauri.store.entries.mockResolvedValue([
      ['uiLanguage', 'zh-TW'],
      ['colorMode', 'dark'],
      ['articlePageSize', '无效值'],
      ['erogamescapeUsername', '旧账号'],
      ['erogamescapePassword', '旧密码'],
    ]);

    await initSettings();

    expect(tauri.store.entries).toHaveBeenCalledOnce();
    expect(tauri.store.get).not.toHaveBeenCalled();
    expect(useSettingsStore.getState()).toMatchObject({
      colorMode: 'dark',
      uiLanguage: 'zh-TW',
      articlePageSize: 100,
      erogamescapeCredentials: { username: '旧账号', password: '旧密码' },
    });
  });

  it('将账号与密码写入同一个设置项', async () => {
    const credentials = { username: '新账号', password: '新密码' };
    await useSettingsStore.getState().setErogamescapeCredentials(credentials);

    expect(tauri.store.set).toHaveBeenCalledExactlyOnceWith('erogamescapeCredentials', credentials);
    expect(tauri.store.save).toHaveBeenCalledOnce();
    expect(useSettingsStore.getState().erogamescapeCredentials).toEqual(credentials);
  });

  it('保存失败时恢复设置值并保留界面状态', async () => {
    const previous = { username: '已保存账号', password: '已保存密码' };
    const next = { username: '待保存账号', password: '待保存密码' };
    useSettingsStore.setState({ erogamescapeCredentials: previous });
    tauri.store.get.mockResolvedValue(previous);
    tauri.store.save.mockRejectedValue(new Error('无法保存设置'));

    await expect(useSettingsStore.getState().setErogamescapeCredentials(next))
      .rejects.toThrow('无法保存设置');

    expect(tauri.store.set).toHaveBeenNthCalledWith(1, 'erogamescapeCredentials', next);
    expect(tauri.store.set).toHaveBeenNthCalledWith(2, 'erogamescapeCredentials', previous);
    expect(useSettingsStore.getState().erogamescapeCredentials).toEqual(previous);
  });
});
