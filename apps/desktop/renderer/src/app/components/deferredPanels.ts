import { deferPanel } from './deferPanel';

export const SettingsPage = deferPanel(() => import('./SettingsPage').then(module => ({ default: module.SettingsPage })));
export const CapabilitiesPanel = deferPanel(() => import('./CapabilitiesPanel').then(module => ({ default: module.CapabilitiesPanel })));
export const AutomationCenter = deferPanel(() => import('../../automations/AutomationCenter').then(module => ({ default: module.AutomationCenter })));
export const WorkbenchPanel = deferPanel(() => import('../../workbench/WorkbenchPanel').then(module => ({ default: module.WorkbenchPanel })));
export const ReadOnlyConversationView = deferPanel(() => import('../../project-agent/drawer/ReadOnlyConversationView').then(module => ({ default: module.ReadOnlyConversationView })));
