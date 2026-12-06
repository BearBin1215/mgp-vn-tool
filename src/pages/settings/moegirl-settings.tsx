import { useState } from 'react';
import { Alert, Card, Button, Typography, Space, Select, Popover, Input, InputNumber } from 'antd';
import { InfoCircleOutlined } from '@ant-design/icons';
import { useTranslation } from 'react-i18next';
import { useSettingsStore } from '@/stores/settings-store';
import { useMoegirlStore } from '@/stores/moegirl-store';
import { groupLabels } from '@/lib/moegirl-dict';
import { formatError } from '@/utils/error';
import type { MoegirlHost } from '@/lib/types';
import MoegirlLoginDialog from './moegirl-login-dialog';
import SettingItem from './setting-item';

/** 萌娘百科设置 */
export default function MoegirlSettings() {
  const { t } = useTranslation();
  const moegirlApiHost = useSettingsStore((s) => s.moegirlApiHost);
  const setMoegirlApiHost = useSettingsStore((s) => s.setMoegirlApiHost);
  const moegirlJumpHost = useSettingsStore((s) => s.moegirlJumpHost);
  const setMoegirlJumpHost = useSettingsStore((s) => s.setMoegirlJumpHost);
  const moegirlUserAgent = useSettingsStore((s) => s.moegirlUserAgent);
  const setMoegirlUserAgent = useSettingsStore((s) => s.setMoegirlUserAgent);
  const moegirlRetries = useSettingsStore((s) => s.moegirlRetries);
  const setMoegirlRetries = useSettingsStore((s) => s.setMoegirlRetries);
  const moegirlRetryDelay = useSettingsStore((s) => s.moegirlRetryDelay);
  const setMoegirlRetryDelay = useSettingsStore((s) => s.setMoegirlRetryDelay);
  const moegirlTimeout = useSettingsStore((s) => s.moegirlTimeout);
  const setMoegirlTimeout = useSettingsStore((s) => s.setMoegirlTimeout);
  // 登录态与资料统一来自会话 store，资料由 Rust 缓存并随快照下发
  const moegirlUsername = useMoegirlStore((s) => s.username);
  const profile = useMoegirlStore((s) => s.profile);
  const warning = useMoegirlStore((s) => s.warning);
  const dismissWarning = useMoegirlStore((s) => s.dismissWarning);
  const logout = useMoegirlStore((s) => s.logout);

  const [loginDialogOpen, setLoginDialogOpen] = useState(false);

  const moegirlGroups = profile?.groups ?? [];
  const moegirlRights = profile?.rights ?? [];
  const moegirlDisplayname = profile?.displayname ?? null;
  const moegirlDisplaytag = profile?.displaytag ?? null;

  /** 显示昵称，格式为 displayname#displaytag，未设置时为 null */
  const nickname = moegirlDisplayname
    ? `${moegirlDisplayname}${moegirlDisplaytag ? `#${moegirlDisplaytag}` : ''}`
    : null;

  return (
    <>
      <Card title={t('萌娘百科')} id='network-section'>
        <div className='flex flex-col gap-4'>
          <SettingItem
            label={t('登录账号')}
            description={t('用于请求萌娘百科API，建议使用机器人账号登录（如果有）')}
            help={t('目前而言，仅机器人等拥有API高限制的账号、或维护姬等拥有特定页面查看权限的账号有用，普通账号登录无影响')}
          >
            {moegirlUsername ? (
              <Space>
                <Typography.Text type='secondary'>{nickname || moegirlUsername}</Typography.Text>
                <Popover
                  content={
                    <div className='max-w-175'>
                      {nickname && <div><b>{t('用户名：')}</b>{moegirlUsername}</div>}
                      <div><b>{t('用户组：')}</b>{moegirlGroups.filter((g) => g !== '*').map((g) => t(groupLabels[g] || g)).join('，') || t('无')}</div>
                      <div><b>{t('权限：')}</b>{moegirlRights.join(', ') || t('无')}</div>
                    </div>
                  }
                  trigger='hover'
                >
                  <InfoCircleOutlined className='cursor-pointer' />
                </Popover>
                <Button danger onClick={() => void logout()}>{t('退出')}</Button>
              </Space>
            ) : (
              <Button type='primary' onClick={() => setLoginDialogOpen(true)}>{t('登录')}</Button>
            )}
          </SettingItem>
          {warning && (
            <Alert
              type='warning'
              showIcon
              closable
              title={formatError(warning)}
              onClose={dismissWarning}
            />
          )}
          <SettingItem label={t('请求地址')} description={t('请求萌娘百科 API 的域名')}>
            <Select
              className='w-60!'
              value={moegirlApiHost}
              onChange={(v) => setMoegirlApiHost(v)}
              options={[
                { value: 'zh.moegirl.org.cn', label: 'zh.moegirl.org.cn' },
                { value: 'mzh.moegirl.org.cn', label: 'mzh.moegirl.org.cn' },
              ]}
            />
          </SettingItem>
          <SettingItem label={t('跳转地址')} description={t('点击萌百链接时跳转的域名')}>
            <Select
              className='w-60!'
              value={moegirlJumpHost}
              onChange={(v) => setMoegirlJumpHost(v as MoegirlHost | 'same')}
              options={[
                { value: 'same', label: t('和请求地址一致') },
                { value: 'zh.moegirl.org.cn', label: 'zh.moegirl.org.cn' },
                { value: 'mzh.moegirl.org.cn', label: 'mzh.moegirl.org.cn' },
              ]}
            />
          </SettingItem>
          <SettingItem label={t('请求超时')} description={t('单个请求的超时时长')}>
            <InputNumber
              className='w-60!'
              min={5}
              max={300}
              precision={0}
              value={moegirlTimeout}
              onChange={(v) => v !== null && setMoegirlTimeout(v)}
              suffix='s'
            />
          </SettingItem>
          <SettingItem label={t('请求重试')} description={t('请求失败时的重试次数和间隔')}>
            <div className='flex gap-1'>
              <InputNumber
                className='w-22!'
                min={0}
                max={10}
                precision={0}
                controls={false}
                value={moegirlRetries}
                onChange={(v) => v !== null && setMoegirlRetries(v)}
                suffix={t('次')}
              />
              <InputNumber
                className='w-37!'
                min={100}
                max={30000}
                precision={0}
                controls={false}
                value={moegirlRetryDelay}
                onChange={(v) => v !== null && setMoegirlRetryDelay(v)}
                prefix={t('间隔')}
                suffix='ms'
              />
            </div>
          </SettingItem>
          <SettingItem label='User-Agent' description={t('请求萌娘百科时使用的 User-Agent')}>
            <Input
              className='w-60!'
              value={moegirlUserAgent}
              onChange={(e) => setMoegirlUserAgent(e.target.value)}
              allowClear
            />
          </SettingItem>
        </div>
      </Card>

      <MoegirlLoginDialog
        open={loginDialogOpen}
        onClose={() => setLoginDialogOpen(false)}
      />
    </>
  );
}
