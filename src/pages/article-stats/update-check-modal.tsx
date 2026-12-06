import { useMemo, useState } from 'react';
import {
  Alert,
  App,
  Button,
  DatePicker,
  Input,
  Modal,
  Space,
  Table,
  Tag,
  type TableColumnsType,
} from 'antd';
import { CloudUploadOutlined } from '@ant-design/icons';
import dayjs from 'dayjs';
import { useTranslation } from 'react-i18next';
import MoegirlLink from '@/components/moegirl-link';
import { useArticleStore } from '@/stores/article-store';
import { verifyArticleAppend, type AppendRow, type AppendVerification, type UpdateCandidate } from '@/api/articles';
import { formatError } from '@/utils/error';

interface UpdateCheckModalProps {
  open: boolean;
  onClose: () => void;
}

type RowPatch = Partial<Pick<UpdateCandidate, 'ja' | 'brand' | 'releaseDate' | 'creationDate'>>;

export default function UpdateCheckModal({ open, onClose }: UpdateCheckModalProps) {
  const { message } = App.useApp();
  const { t } = useTranslation();

  const candidates = useArticleStore((s) => s.candidates);
  const checking = useArticleStore((s) => s.checking);
  const append = useArticleStore((s) => s.append);
  const pendingAppend = useArticleStore((s) => s.pendingAppend);
  const finishAppendVerification = useArticleStore((s) => s.finishAppendVerification);

  const [edits, setEdits] = useState<Record<string, RowPatch>>({});
  // 手动勾选前，默认选中无需核对的候选。
  const [selectedKeys, setSelectedKeys] = useState<string[] | null>(null);
  const [operation, setOperation] = useState<'submit' | 'verify' | null>(null);
  const [verification, setVerification] = useState<AppendVerification | null>(null);
  const busy = operation !== null;
  const editingDisabled = busy || pendingAppend !== null;

  const rows = useMemo(
    () => candidates.map((candidate) => ({ ...candidate, ...(edits[candidate.title] ?? {}) })),
    [candidates, edits],
  );

  const defaultSelectedKeys = useMemo(
    () => candidates.filter((candidate) => !candidate.needsReview).map((candidate) => candidate.title),
    [candidates],
  );

  const effectiveSelectedKeys = selectedKeys ?? defaultSelectedKeys;

  const updateRow = (title: string, patch: RowPatch) => {
    setEdits((prev) => ({
      ...prev,
      [title]: { ...(prev[title] ?? {}), ...patch },
    }));
  };

  const handleClose = () => {
    if (!pendingAppend) {
      setEdits({});
      setSelectedKeys(null);
    }
    onClose();
  };

  const handleSubmit = async () => {
    if (pendingAppend || busy) { return; }
    const chosen = rows.filter((row) => effectiveSelectedKeys.includes(row.title));
    if (chosen.length === 0) {
      message.warning(t('请先勾选要提交的条目'));
      return;
    }
    setOperation('submit');
    try {
      const appendRows: AppendRow[] = chosen.map((row) => ({
        originalName: row.ja,
        title: row.title,
        brand: row.brand,
        releaseDate: row.releaseDate,
        creationDate: row.creationDate,
      }));
      const result = await append(appendRows);
      if (result.status === 'written') {
        if (result.warnings.length > 0) {
          message.warning(
            t('已追加 {{count}} 条数据，但部分后续步骤失败：{{detail}}', {
              count: chosen.length,
              detail: result.warnings.map(formatError).join('\n'),
            }),
            8,
          );
        } else {
          message.success(t('已向统计表追加 {{count}} 条数据', { count: chosen.length }));
        }
        handleClose();
        return;
      }
      message.error(formatError(result.failure), result.status === 'unknown' ? 10 : 8);
    } catch (err) {
      message.error(formatError(err), 6);
    } finally {
      setOperation(null);
    }
  };

  const handleVerify = async () => {
    if (!pendingAppend || busy) { return; }
    setOperation('verify');
    setVerification(null);
    try {
      setVerification(await verifyArticleAppend(pendingAppend));
    } catch (error) {
      message.error(t('核对写入结果失败（{{detail}}）', { detail: formatError(error) }));
    } finally {
      setOperation(null);
    }
  };

  const handleFinishVerification = () => {
    if (!verification) { return; }
    finishAppendVerification([...verification.matched, ...verification.conflicts]);
    setSelectedKeys(verification.missing);
    setVerification(null);
  };

  const columns: TableColumnsType<UpdateCandidate> = [
    {
      title: t('条目名'),
      dataIndex: 'title',
      render: (_, record) => (
        <Space size={4}>
          <MoegirlLink title={record.title} />
          {record.needsReview && <Tag color='warning'>{t('需核对')}</Tag>}
        </Space>
      ),
    },
    {
      title: t('原名'),
      dataIndex: 'ja',
      width: 190,
      render: (_, record) => (
        <Input
          size='small'
          disabled={editingDisabled}
          value={record.ja}
          placeholder={t('日文原名')}
          onChange={(e) => updateRow(record.title, { ja: e.target.value })}
        />
      ),
    },
    {
      title: t('制作组织'),
      dataIndex: 'brand',
      width: 150,
      render: (_, record) => (
        <Input
          size='small'
          disabled={editingDisabled}
          value={record.brand}
          onChange={(e) => updateRow(record.title, { brand: e.target.value })}
        />
      ),
    },
    {
      title: t('发行时间'),
      dataIndex: 'releaseDate',
      width: 130,
      render: (_, record) => (
        <DatePicker
          size='small'
          disabled={editingDisabled}
          className='w-full!'
          allowClear
          value={dayjs(record.releaseDate, 'YYYY-MM-DD', true).isValid()
            ? dayjs(record.releaseDate)
            : null}
          placeholder={t('未识别')}
          onChange={(_date, dateString) => updateRow(record.title, { releaseDate: String(dateString) })}
        />
      ),
    },
    {
      title: t('创建时间'),
      dataIndex: 'creationDate',
      width: 130,
      render: (_, record) => (
        <DatePicker
          size='small'
          disabled={editingDisabled}
          className='w-full!'
          allowClear={false}
          value={dayjs(record.creationDate, 'YYYY-MM-DD', true).isValid()
            ? dayjs(record.creationDate)
            : null}
          onChange={(_date, dateString) => updateRow(record.title, { creationDate: String(dateString) })}
        />
      ),
    },
    {
      title: t('分类'),
      dataIndex: 'categories',
      render: (_, record) => (
        <div className='flex flex-wrap gap-1'>
          {record.categories.map((c) => <Tag key={c}>{c}</Tag>)}
        </div>
      ),
    },
  ];

  return (
    <Modal
      open={open}
      title={t('检查更新')}
      width={1000}
      mask={{ closable: false }}
      onCancel={busy ? undefined : handleClose}
      closable={!busy}
      keyboard={!busy}
      footer={
        <Space>
          <Button disabled={busy} onClick={handleClose}>{pendingAppend ? t('关闭') : t('取消')}</Button>
          {pendingAppend ? (
            <>
              {verification && (
                <Button disabled={busy} onClick={handleFinishVerification}>
                  {verification.missing.length > 0 ? t('已人工核对，继续审核') : t('完成核对')}
                </Button>
              )}
              <Button
                type='primary'
                loading={operation === 'verify'}
                onClick={handleVerify}
              >
                {t('核对写入结果')}
              </Button>
            </>
          ) : (
            <Button
              type='primary'
              icon={<CloudUploadOutlined />}
              loading={operation === 'submit'}
              disabled={checking}
              onClick={handleSubmit}
            >
              {t('提交所选（{{count}}）', { count: effectiveSelectedKeys.length })}
            </Button>
          )}
        </Space>
      }
    >
      {pendingAppend && (
        <Alert
          className='mb-3'
          type='warning'
          showIcon
          title={t('上次提交结果不明')}
          description={verification ? (
            <div>
              {verification.matched.length > 0 && (
                <div>{t('表中已有相同行（{{titles}}）', { titles: verification.matched.join('、') })}</div>
              )}
              {verification.conflicts.length > 0 && (
                <div>{t('同名行内容不同或有多行（{{titles}}）', { titles: verification.conflicts.join('、') })}</div>
              )}
              {verification.missing.length > 0 && (
                <div>{t('暂未查到（{{titles}}）', { titles: verification.missing.join('、') })}</div>
              )}
              <div>{t('请在飞书确认缺失条目后再提交。已有同名行的条目请在飞书处理。')}</div>
            </div>
          ) : t('核对将读取飞书统计表。关闭弹窗后，可从检查更新重新打开本次审核。')}
        />
      )}
      <Table
        columns={columns}
        dataSource={rows}
        rowKey='title'
        size='small'
        loading={checking}
        pagination={false}
        scroll={{ y: 420 }}
        locale={{ emptyText: checking ? t('正在检测新条目…') : t('没有检测到新条目') }}
        rowSelection={{
          selectedRowKeys: effectiveSelectedKeys,
          getCheckboxProps: () => ({ disabled: editingDisabled }),
          onChange: (keys) => setSelectedKeys(keys.map(String)),
        }}
      />
    </Modal>
  );
}
