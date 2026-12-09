import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const tauri = vi.hoisted(() => ({
  listen: vi.fn(),
  fetchSession: vi.fn(),
}));

vi.mock('@tauri-apps/api/event', () => ({ listen: tauri.listen }));
vi.mock('@/api/moegirl', () => ({
  fetchSession: tauri.fetchSession,
  loginMoegirl: vi.fn(),
  logoutMoegirl: vi.fn(),
  MOEGIRL_SESSION_EVENT: 'moegirl-session',
}));

describe('萌百会话初始化', () => {
  beforeEach(() => {
    vi.resetAllMocks();
    vi.resetModules();
    tauri.fetchSession.mockResolvedValue({
      session: { seq: 1, username: null, profile: null },
      sessionExpired: false,
    });
  });

  afterEach(() => {
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it('事件订阅失败后可以重试并读取初始快照', async () => {
    vi.useFakeTimers();
    vi.spyOn(console, 'warn').mockImplementation(() => {});
    tauri.listen
      .mockRejectedValueOnce(new Error('事件系统暂不可用'))
      .mockResolvedValue(() => {});
    const { initMoegirlSession } = await import('./moegirl-store');

    await expect(initMoegirlSession()).resolves.toBeUndefined();
    expect(tauri.fetchSession).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(5000);
    await expect(initMoegirlSession()).resolves.toBeUndefined();
    await initMoegirlSession();

    expect(tauri.listen).toHaveBeenCalledTimes(2);
    expect(tauri.fetchSession).toHaveBeenCalledOnce();
  });

  it('采纳失效事件并允许用户关闭提示', async () => {
    const { useMoegirlStore } = await import('./moegirl-store');

    useMoegirlStore.getState().adopt({
      session: { seq: 2, username: null, profile: null },
      sessionExpired: true,
    });
    expect(useMoegirlStore.getState().sessionExpired).toBe(true);

    useMoegirlStore.getState().dismissSessionExpired();
    expect(useMoegirlStore.getState().sessionExpired).toBe(false);
  });
});
