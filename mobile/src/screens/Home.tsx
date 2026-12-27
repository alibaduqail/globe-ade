// The mobile tabs and the button that starts a thread.

import { createNativeBottomTabNavigator } from '@react-navigation/bottom-tabs/unstable';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { Platform } from 'react-native';
import { pageTitle } from '../ui/header.tsx';
import { colors } from '../ui/theme.ts';
import type { HomeTabs, Routes } from './routes.ts';
import { GitHubScreen } from './GitHub.tsx';
import { ActivityScreen } from './Activity.tsx';
import { SettingsScreen } from './Settings.tsx';
import { ThreadsScreen } from './Threads.tsx';

const Tab = createNativeBottomTabNavigator<HomeTabs>();

const IOS_VERSION = Platform.OS === 'ios' ? parseInt(Platform.Version, 10) : 0;

/** What makes iOS draw the button apart from the tabs, which 26 and 27 name differently. */
const APART =
  IOS_VERSION >= 27
    ? ({ tabBarRole: 'prominent' } as const)
    : IOS_VERSION === 26
      ? ({ tabBarSystemItem: 'search' } as const)
      : {};

const icon = (
  ios:
    | 'arrow.triangle.pull'
    | 'chart.bar.fill'
    | 'bubble.left.fill'
    | 'gearshape'
    | 'square.and.pencil',
  android: number,
) =>
  Platform.OS === 'ios'
    ? ({ type: 'sfSymbol', name: ios } as const)
    : ({ type: 'image', source: android } as const);

const Nothing = () => null;

export function HomeScreen({ navigation }: NativeStackScreenProps<Routes, 'Home'>) {
  return (
    <Tab.Navigator
      screenOptions={{
        headerShown: true,
        headerShadowVisible: false,
        headerStyle: { backgroundColor: colors.background },
        headerTintColor: colors.text,
        tabBarActiveTintColor: colors.tint,
      }}
    >
      <Tab.Screen
        name="Threads"
        component={ThreadsScreen}
        options={{
          tabBarLabel: 'Threads',
          tabBarIcon: icon('bubble.left.fill', require('../../assets/tabs/threads.png')),
        }}
      />
      <Tab.Screen
        name="GitHub"
        component={GitHubScreen}
        options={{
          ...pageTitle('GitHub'),
          tabBarLabel: 'GitHub',
          tabBarIcon: icon('arrow.triangle.pull', require('../../assets/tabs/pulls.png')),
        }}
      />
      <Tab.Screen
        name="Activity"
        component={ActivityScreen}
        options={{
          ...pageTitle('Activity'),
          tabBarLabel: 'Activity',
          tabBarIcon: icon('chart.bar.fill', require('../../assets/tabs/activity.png')),
        }}
      />
      <Tab.Screen
        name="Settings"
        component={SettingsScreen}
        options={{
          ...pageTitle('Settings'),
          tabBarLabel: 'Settings',
          tabBarIcon: icon('gearshape', require('../../assets/tabs/settings.png')),
        }}
      />
      <Tab.Screen
        name="Compose"
        component={Nothing}
        options={{
          ...APART,
          headerShown: false,
          tabBarLabel: 'New',
          tabBarIcon: icon('square.and.pencil', require('../../assets/tabs/compose.png')),
          tabBarSelectionEnabled: false,
        }}
        listeners={({ navigation: tabs }) => ({
          tabPress: () => {
            const threads = tabs.getState().routes.find((route) => route.name === 'Threads');
            const { space } = (threads?.params ?? {}) as { space?: string };
            navigation.navigate('NewThread', { space });
          },
        })}
      />
    </Tab.Navigator>
  );
}
