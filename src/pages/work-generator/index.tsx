import { useState, useRef, useMemo } from 'react';
import { App, Button, Input, Modal, Splitter, type InputRef, type TableColumnsType } from 'antd';
import { CheckOutlined } from '@ant-design/icons';
import { useTranslation } from 'react-i18next';
import Page from '@/components/page';
import CodePanel from '@/components/code-panel';
import EmptyPlaceholder from '@/components/empty-placeholder';
import HelpButton from '@/components/help-button';
import DataTablePanel from '@/components/data-table-panel';
import MoegirlLink from '@/components/moegirl-link';
import SearchInput, { type SearchInputOption } from '@/components/search-input';
import { searchGames, type GameSearchResult } from '@/api/erogamescape';
import {
  generateWork,
  type StaffRecord,
  type WorkTables,
  type WorkTransplant,
} from '@/api/generate';
import { shokushuLabels, shokushuDetailLabels } from '@/lib/erogamescape-dict';
import { formatError } from '@/utils/error';
import { resolveInputId } from '@/utils/text';
import { toTableData } from '@/utils/table';

type TableStaffRecord = StaffRecord & { key: string };
type TableTransplant = WorkTransplant & { key: string };
type TableSequel = { name: string; key: string };

/** 搜索下拉的日期展示：待定 / 未知发售日 / 原日期 */
const searchDateLabel = (item: GameSearchResult, t: (key: string) => string): string => {
  if (item.dateStatus === 'pending') { return t('待定'); }
  if (item.dateStatus === 'unknown') { return t('未知发售日'); }
  return item.sellday;
};

export default function WorkGenerator() {
  const { message } = App.useApp();
  const { t } = useTranslation();

  /** STAFF/CAST/音乐记录列，依赖 t 随界面语言变化重建 */
  const staffColumns: TableColumnsType<TableStaffRecord> = useMemo(() => [
    {
      title: t('职种'),
      dataIndex: 'shubetu',
      key: 'shubetu',
      width: 80,
      render: (value: string) => shokushuLabels[value] || value,
    },
    {
      title: t('担当'),
      dataIndex: 'shubetuDetail',
      key: 'shubetuDetail',
      width: 80,
      render: (value: string) => shokushuDetailLabels[value] || value,
    },
    {
      title: t('详情'),
      dataIndex: 'shubetuDetailName',
      key: 'shubetuDetailName',
      width: 200,
    },
    {
      title: t('人员'),
      dataIndex: 'name',
      key: 'name',
      width: 150,
    },
  ], [t]);

  /** 移植版原始数据列 */
  const transplantColumns: TableColumnsType<TableTransplant> = useMemo(() => [
    {
      title: t('平台'),
      dataIndex: 'platformLabel',
      key: 'platformLabel',
      width: 120,
    },
    {
      title: t('发售日期'),
      dataIndex: 'sellday',
      key: 'sellday',
      width: 120,
    },
    {
      title: t('制作组织'),
      dataIndex: 'brand',
      key: 'brand',
    },
  ], [t]);

  /** 续作原始数据列 */
  const sequelColumns: TableColumnsType<TableSequel> = useMemo(() => [
    { title: t('游戏名'), dataIndex: 'name', key: 'name' },
  ], [t]);

  const [searchValue, setSearchValue] = useState('');
  const [selected, setSelected] = useState<SearchInputOption<string> | null>(null);
  const selectedId = selected?.id ?? null;

  // 生成中、未获取到数据状态
  const [generating, setGenerating] = useState(false);
  // 代码已展示但仍在后续阶段更新中：作为左侧代码区遮罩开关
  const [regenerating, setRegenerating] = useState(false);
  // 当前渐进生成阶段，驱动遮罩文案
  const [genPhase, setGenPhase] = useState<'wiki' | 'music' | null>(null);

  const [workTables, setWorkTables] = useState<WorkTables | null>(null);

  // STAFF/CAST/音乐 记录：shubetu=5 为声优（CAST），6 为歌手（音乐），其余为 STAFF，分表格展示
  const { castTableData, staffTableData, musicStaffTableData, transplantTableData, sequelTableData } = useMemo(() => {
    if (!workTables) {
      return { castTableData: [], staffTableData: [], musicStaffTableData: [], transplantTableData: [], sequelTableData: [] };
    }
    return {
      castTableData: toTableData(workTables.staff.filter((s) => s.shubetu === '5')),
      staffTableData: toTableData(workTables.staff.filter((s) => !['5', '6'].includes(s.shubetu))),
      musicStaffTableData: toTableData(workTables.staff.filter((s) => s.shubetu === '6')),
      transplantTableData: toTableData(workTables.transplants),
      sequelTableData: toTableData(workTables.sequels.map((name) => ({ name }))),
    };
  }, [workTables]);
  // 是否有源数据表格（与 cv-generator 一致：按具体数据数组判断，决定 Splitter / 仅代码 / 空状态）
  const hasSourceData =
    castTableData.length > 0 ||
    staffTableData.length > 0 ||
    musicStaffTableData.length > 0 ||
    transplantTableData.length > 0 ||
    sequelTableData.length > 0;

  // 右侧原始数据表格分段，memoize 以配合 DataTablePanel 的 memo 优化
  const tableSections = useMemo(() => [
    { title: 'CAST', columns: staffColumns, dataSource: castTableData },
    { title: 'STAFF', columns: staffColumns, dataSource: staffTableData },
    { title: t('关联音乐'), columns: staffColumns, dataSource: musicStaffTableData },
    { title: t('移植版'), columns: transplantColumns, dataSource: transplantTableData },
    { title: t('续作'), columns: sequelColumns, dataSource: sequelTableData },
  ], [t, castTableData, staffTableData, musicStaffTableData, transplantTableData, sequelTableData]);

  // 生成结果
  const [wikitext, setWikitext] = useState('');

  /** 名称搜索：调用批评空间接口并映射为下拉选项，按发售日从旧到新排列 */
  const handleFetchOptions = async (keyword: string): Promise<SearchInputOption<string>[]> => {
    const results = await searchGames(keyword);
    return results
      .sort((a, b) => a.sellday.localeCompare(b.sellday))
      .map((item) => ({
        value: item.id,
        label: t('{{name}}（{{brand}} - {{date}}）', {
          name: item.gamename,
          brand: item.brandname || t('未知制作组织'),
          // 日期状态由后端判定，界面只负责翻译
          date: searchDateLabel(item, t),
        }),
        id: item.id,
        display: item.gamename,
        data: item.defaultTitle,
      }));
  };

  // 显示输入条目名弹窗
  const [modalOpen, setModalOpen] = useState(false);
  // 弹窗内输入的条目名
  const [articleName, setArticleName] = useState('');
  const nameInputRef = useRef<InputRef>(null);
  // 生成调用序号：只接受当前调用的阶段消息
  const callRef = useRef(0);

  /** 控制点击开始生成按钮 */
  const canConfirm = resolveInputId(selectedId, searchValue) !== null;
  /** 点击「开始生成」：解析作品 id 并打开条目名输入弹窗 */
  const handleConfirm = () => {
    const id = resolveInputId(selectedId, searchValue);
    if (!id) {
      return;
    }
    // 下拉选中时用后端给出的默认条目名；直接输入数字 id 时留空
    setArticleName(selected?.data ?? '');
    setModalOpen(true);
  };

  /** 条目名输入弹窗确认：查询作品详情并生成条目 wikitext */
  const handleModalOk = async () => {
    const id = resolveInputId(selectedId, searchValue);
    const name = articleName.trim();
    if (!id || !name) {
      return;
    }
    setModalOpen(false);
    const call = ++callRef.current;
    setGenerating(true);
    setRegenerating(true);
    setGenPhase(null);
    setWikitext('');
    setWorkTables(null);
    try {
      const result = await generateWork(Number(id), name, {
        onData: (data) => {
          if (call === callRef.current) { setWorkTables(data); }
        },
        onPreview: (text, first) => {
          if (call !== callRef.current) { return; }
          setWikitext(text);
          setGenPhase(first ? 'wiki' : 'music');
        },
      });
      if (call !== callRef.current) { return; }
      setWikitext(result.wikitext);
      result.warnings.forEach((warning) => message.warning(formatError(warning), 5));
      message.success(t('生成完成'));
    } catch (e) {
      if (call === callRef.current) {
        message.error(t('查询失败: {{detail}}', { detail: formatError(e) }));
      }
    } finally {
      if (call === callRef.current) {
        setGenerating(false);
        setRegenerating(false);
        setGenPhase(null);
      }
    }
  };

  return (
    <Page
      className='flex flex-col'
      actions={
        <HelpButton>
          <li>{t('本功能以')} <MoegirlLink title='Template:页面格式/视觉小说'>Template:页面格式/视觉小说</MoegirlLink> {t('为模板，生成后可按个人习惯调整格式、措辞等。')}</li>
          <li>{t('数据来自批评空间，使用前建议前往设置调整批评空间相关网络设置。')}</li>
          <li>{t('批评空间会把全角！？一律转换成半角，这里一律改全角，可能也要另外确认。')}</li>
          <li>{t('STAFF、CAST等内链根据名称获取站内页面名称，遇到假名等如果没有重定向就查不到。')}</li>
          <li>{t('提交前务必认真检查内容，如有错漏本工具不承担责任。')}</li>
        </HelpButton>
      }
    >
      <div className='flex gap-2 shrink-0 mb-2'>
        <SearchInput
          className='flex-1'
          onValueChange={setSearchValue}
          onSelectionChange={setSelected}
          fetchOptions={handleFetchOptions}
          disabled={generating}
          placeholder={t('通过名称查找或直接输入批评空间作品 id 开始生成')}
        />
        <Button
          type='primary'
          icon={<CheckOutlined />}
          loading={generating}
          disabled={!canConfirm}
          onClick={handleConfirm}
        >
          {t('开始生成')}
        </Button>
      </div>

      {hasSourceData && (
        <Splitter className='flex-1 min-h-0 px-4 pb-4'>
          {/* 左侧：生成代码 */}
          <Splitter.Panel
            defaultSize='60%'
            min='30%'
            className='flex flex-col min-w-0'
          >
            <CodePanel
              variant='inset'
              text={wikitext}
              loading={regenerating}
              loadingDescription={genPhase === 'wiki' ? t('正在查询萌娘百科信息...') : t('正在获取音乐详情...')}
            />
          </Splitter.Panel>

          {/* 右侧：批评空间原始数据 */}
          <Splitter.Panel
            defaultSize='40%'
            min='20%'
            max='70%'
            collapsible={{ start: true, showCollapsibleIcon: true }}
            className='flex flex-col min-w-0'
          >
            <DataTablePanel
              header={t('批评空间原始数据')}
              sections={tableSections}
            />
          </Splitter.Panel>
        </Splitter>
      )}

      {/* 没有源数据时，仅展示代码 */}
      {!hasSourceData && wikitext && (
        <div className='flex-1 min-h-0 px-4 pb-4'>
          <div className='flex flex-col h-full'>
            <CodePanel
              variant='standalone'
              text={wikitext}
              loading={regenerating}
              loadingDescription={genPhase === 'wiki' ? t('正在查询萌娘百科信息...') : t('正在获取音乐详情...')}
            />
          </div>
        </div>
      )}

      {!hasSourceData && !wikitext && (
        <EmptyPlaceholder />
      )}

      {/* 条目名输入弹窗 */}
      <Modal
        open={modalOpen}
        title={t('输入条目名')}
        okText={t('确定')}
        cancelText={t('取消')}
        okButtonProps={{ disabled: !articleName.trim() }}
        onOk={handleModalOk}
        onCancel={() => setModalOpen(false)}
        afterOpenChange={(visible) => { if (visible) { nameInputRef.current?.focus(); } }}
        width={480}
      >
        <Input
          ref={nameInputRef}
          value={articleName}
          onChange={(e) => setArticleName(e.target.value)}
          onPressEnter={handleModalOk}
        />
      </Modal>
    </Page>
  );
}
