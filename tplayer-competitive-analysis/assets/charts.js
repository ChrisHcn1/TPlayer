// Competitive Analysis Charts — ECharts
(function() {
  var style = getComputedStyle(document.documentElement);
  var accent = style.getPropertyValue('--accent').trim();
  var accent2 = style.getPropertyValue('--accent2').trim();
  var ink = style.getPropertyValue('--ink').trim();
  var muted = style.getPropertyValue('--muted').trim();
  var rule = style.getPropertyValue('--rule').trim();
  var bg2 = style.getPropertyValue('--bg2').trim();
  var success = '#059669';
  var warn = '#d97706';
  var danger = '#dc2626';

  // ===== Radar Chart =====
  var radarChart = echarts.init(document.getElementById('chart-radar'), null, { renderer: 'svg' });

  // Dimension scores (0-10) — consistent scale
  // Dimensions: 音质解码, 播放链路, 曲库管理, 跨平台车机, 系统集成, 可扩展性, 歌词元数据, 网络在线
  var dims = ['音质解码', '播放链路', '曲库管理', '跨平台车机', '系统集成', '可扩展性', '歌词元数据', '网络在线'];
  var indicators = dims.map(function(d) { return { name: d, max: 10 }; });

  var series = [
    { name: 'TPlayer Next', color: warn,   data: [9.2, 8.5, 8.0, 8.8, 8.5, 4.5, 8.0, 1.5] },
    { name: 'foobar2000',   color: accent2, data: [9.5, 9.0, 9.0, 8.0, 9.0, 10.0, 7.0, 8.0] },
    { name: 'AIMP',         color: accent, data: [9.3, 8.8, 7.8, 8.5, 8.5, 6.5, 5.5, 8.5] },
    { name: 'MusicBee',     color: success, data: [8.5, 8.5, 9.5, 3.0, 9.0, 8.0, 7.5, 4.0] },
    { name: 'SPlayer-Next', color: danger, data: [7.5, 6.5, 6.0, 3.5, 7.5, 3.0, 8.5, 7.0] },
    { name: 'Salt Player',  color: '#6366f1', data: [8.0, 6.0, 6.5, 7.0, 5.0, 4.0, 6.5, 1.0] }
  ];

  radarChart.setOption({
    tooltip: { trigger: 'item', appendToBody: true },
    legend: {
      data: series.map(function(s) { return s.name; }),
      bottom: 10,
      textStyle: { color: ink, fontSize: 12 }
    },
    radar: {
      indicator: indicators,
      shape: 'polygon',
      splitNumber: 5,
      center: ['50%', '50%'],
      radius: '60%',
      axisName: { color: ink, fontSize: 12 },
      splitLine: { lineStyle: { color: rule } },
      splitArea: { areaStyle: { color: ['#fafbfc', bg2, '#fafbfc', bg2, '#fafbfc'] } },
      axisLine: { lineStyle: { color: rule } }
    },
    series: [{
      type: 'radar',
      emphasis: { lineStyle: { width: 3 } },
      data: series.map(function(s) {
        return {
          name: s.name,
          value: s.data,
          symbolSize: 6,
          itemStyle: { color: s.color, borderColor: '#fff', borderWidth: 1 },
          lineStyle: { color: s.color, width: 2 },
          areaStyle: { color: s.color, opacity: 0.12 }
        };
      })
    }],
    animation: false
  });

  window.addEventListener('resize', function() { radarChart.resize(); });

  // ===== Scores Bar Chart =====
  var scoreChart = echarts.init(document.getElementById('chart-scores'), null, { renderer: 'svg' });
  var scoreLabels = ['foobar2000', 'AIMP', 'MusicBee', 'TPlayer Next', 'Salt Player', 'SPlayer-Next'];
  var scoreValues = [86.0, 82.0, 81.0, 76.5, 69.0, 64.0];
  var scoreColors = [accent2, accent, success, warn, '#6366f1', danger];

  scoreChart.setOption({
    tooltip: { trigger: 'axis', appendToBody: true, axisPointer: { type: 'shadow' } },
    grid: { left: 140, right: 40, top: 30, bottom: 30 },
    xAxis: {
      type: 'value',
      max: 100,
      axisLine: { lineStyle: { color: rule } },
      axisLabel: { color: muted },
      splitLine: { lineStyle: { color: rule, type: 'dashed' } }
    },
    yAxis: {
      type: 'category',
      data: scoreLabels.reverse(),
      axisLine: { lineStyle: { color: rule } },
      axisLabel: { color: ink, fontSize: 13, fontWeight: 500 }
    },
    series: [{
      type: 'bar',
      data: scoreValues.reverse(),
      barWidth: 26,
      itemStyle: {
        borderRadius: [0, 4, 4, 0],
        color: function(params) { return scoreColors.slice().reverse()[params.dataIndex]; }
      },
      label: {
        show: true,
        position: 'right',
        formatter: '{c}',
        color: ink,
        fontSize: 13,
        fontWeight: 700
      }
    }],
    animation: false
  });

  window.addEventListener('resize', function() { scoreChart.resize(); });

  // ===== Positioning Scatter Chart =====
  var posChart = echarts.init(document.getElementById('chart-position'), null, { renderer: 'svg' });

  // X: Feature depth (0-10), Y: Platform coverage (0-10)
  var posData = [
    { name: 'foobar2000',   value: [9.5, 9.0], color: accent2, icon: 'image://' },
    { name: 'AIMP',         value: [8.8, 8.5], color: accent },
    { name: 'MusicBee',     value: [9.2, 3.0], color: success },
    { name: 'TPlayer Next', value: [7.5, 7.5], color: warn },
    { name: 'Salt Player',  value: [6.0, 5.5], color: '#6366f1' },
    { name: 'SPlayer-Next', value: [5.5, 4.0], color: danger }
  ];

  posChart.setOption({
    tooltip: { trigger: 'item', appendToBody: true, formatter: function(p) { return p.name + '<br/>功能深度: ' + p.value[0] + '<br/>平台覆盖: ' + p.value[1]; } },
    grid: { left: 70, right: 40, top: 40, bottom: 60 },
    xAxis: {
      name: '功能深度 →',
      nameLocation: 'middle',
      nameGap: 32,
      nameTextStyle: { color: ink, fontWeight: 600 },
      min: 0, max: 10,
      axisLine: { lineStyle: { color: rule } },
      axisLabel: { color: muted },
      splitLine: { lineStyle: { color: rule, type: 'dashed' } }
    },
    yAxis: {
      name: '↑ 平台覆盖度',
      nameTextStyle: { color: ink, fontWeight: 600 },
      min: 0, max: 10,
      axisLine: { lineStyle: { color: rule } },
      axisLabel: { color: muted },
      splitLine: { lineStyle: { color: rule, type: 'dashed' } }
    },
    series: [{
      type: 'scatter',
      data: posData.map(function(d) {
        return {
          name: d.name,
          value: d.value,
          symbolSize: d.name === 'TPlayer Next' ? 60 : 48,
          itemStyle: {
            color: d.color,
            opacity: 0.85,
            borderColor: '#fff',
            borderWidth: 2,
            shadowBlur: 8,
            shadowColor: d.color + '66'
          },
          label: {
            show: true,
            position: 'top',
            formatter: d.name,
            color: ink,
            fontWeight: 700,
            fontSize: d.name === 'TPlayer Next' ? 13 : 11
          }
        };
      }),
      markLine: {
        silent: true,
        symbol: 'none',
        lineStyle: { color: rule, type: 'dotted', width: 1 },
        data: [
          { xAxis: 7 },
          { yAxis: 6 }
        ]
      }
    }],
    animation: false
  });

  window.addEventListener('resize', function() { posChart.resize(); });
})();
