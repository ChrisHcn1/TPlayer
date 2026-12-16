/**
 * EmptyState.vue 组件测试
 * 覆盖：三态变体（empty/loading/error）的文案、图标、无障碍语义与插槽。
 */
import { describe, it, expect } from 'vitest'
import { mount } from '@vue/test-utils'

import EmptyState from './EmptyState.vue'

describe('EmptyState.vue — 状态变体契约', () => {
  it('默认空态：内置默认标题 + 空盒图标，无 role/aria-live', () => {
    const wrapper = mount(EmptyState)
    expect(wrapper.find('.empty-state--empty').exists()).toBe(true)
    expect(wrapper.find('.empty-state__title').text()).toBe('暂无内容')
    expect(wrapper.find('.empty-state').attributes('role')).toBeUndefined()
  })

  it('加载态：loading 文案 + loader 图标带 spin + role=status', () => {
    const wrapper = mount(EmptyState, { props: { variant: 'loading' } })
    expect(wrapper.find('.empty-state--loading').exists()).toBe(true)
    expect(wrapper.find('.empty-state__title').text()).toBe('加载中…')
    expect(wrapper.find('.empty-state').attributes('role')).toBe('status')
    expect(wrapper.find('.empty-state').attributes('aria-live')).toBe('polite')
    const icon = wrapper.findComponent({ name: 'Icon' })
    expect(icon.props('name')).toBe('loader')
    expect(icon.props('spin')).toBe(true)
  })

  it('错误态：error 文案 + 警告图标 + role=alert，自定义错误描述可见', () => {
    const wrapper = mount(EmptyState, {
      props: { variant: 'error', description: '读取失败：磁盘不可达' },
    })
    expect(wrapper.find('.empty-state--error').exists()).toBe(true)
    expect(wrapper.find('.empty-state__title').text()).toBe('加载失败')
    expect(wrapper.find('.empty-state__description').text()).toBe('读取失败：磁盘不可达')
    expect(wrapper.find('.empty-state').attributes('role')).toBe('alert')
    expect(wrapper.find('.empty-state').attributes('aria-live')).toBe('assertive')
    const icon = wrapper.findComponent({ name: 'Icon' })
    expect(icon.props('name')).toBe('alert-triangle')
  })

  it('自定义标题优先于变体默认文案', () => {
    const wrapper = mount(EmptyState, {
      props: { variant: 'loading', title: '正在解析 SACD…' },
    })
    expect(wrapper.find('.empty-state__title').text()).toBe('正在解析 SACD…')
  })

  it('默认插槽作为操作区渲染', () => {
    const wrapper = mount(EmptyState, {
      slots: { default: '<button id="retry">重试</button>' },
    })
    expect(wrapper.find('.empty-state__action #retry').exists()).toBe(true)
  })
})
