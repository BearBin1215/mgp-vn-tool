import { Outlet } from 'react-router';
import { Alert, Layout as AntLayout } from 'antd';
import { formatError } from '@/utils/error';
import { useMoegirlStore } from '@/stores/moegirl-store';
import { useSettingsStore } from '@/stores/settings-store';
import Menu from './menu';
import './index.css';

const siderWidth = 240;

/** 基础布局 */
export default function Layout() {
  const colorMode = useSettingsStore((state) => state.colorMode);
  const warning = useMoegirlStore((state) => state.warning);
  const sessionExpired = useMoegirlStore((state) => state.sessionExpired);
  const dismissWarning = useMoegirlStore((state) => state.dismissWarning);
  const dismissSessionExpired = useMoegirlStore((state) => state.dismissSessionExpired);

  return (
    <AntLayout className='relative h-screen z-10 bg-transparent!'>
      <AntLayout.Sider
        width={siderWidth}
        theme={colorMode === 'dark' ? 'dark' : 'light'}
        className='layout-sider'
      >
        <Menu />
      </AntLayout.Sider>
      <AntLayout className='flex flex-col bg-transparent!'>
        {(sessionExpired || warning) && (
          <div className='flex flex-col gap-2 p-2 pb-0'>
            {sessionExpired && (
              <Alert
                type='warning'
                showIcon
                closable
                title={formatError({ code: 'moegirl_login_expired', detail: '登录状态已失效，请重新登录' })}
                onClose={dismissSessionExpired}
              />
            )}
            {warning && (
              <Alert
                type='warning'
                showIcon
                closable
                title={formatError(warning)}
                onClose={dismissWarning}
              />
            )}
          </div>
        )}
        <Outlet />
      </AntLayout>
    </AntLayout>
  );
}
