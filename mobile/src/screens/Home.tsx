// The tab bar: the message boards, the threads, the settings, and a button that starts a thread.

import { createNativeBottomTabNavigator } from '@react-navigation/bottom-tabs/unstable';
import type { NativeStackScreenProps } from '@react-navigation/native-stack';
import { useEffect, useState } from 'react';
import { Platform } from 'react-native';
import { badge } from '../present-boards.ts';
import { pageTitle } from '../ui/header.tsx';
import { colors } from '../ui/theme.ts';
import { client, useNeedCount } from '../ui/phone.ts';
import { MainChatScreen } from './MainChat.tsx';
import type { HomeTabs, Routes } from './routes.ts';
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

const icon = (ios: 'number' | 'bubble.left.fill' | 'gearshape' | 'square.and.pencil', android: number) =>
  Platform.OS === 'ios'
    ? ({ type: 'sfSymbol', name: ios } as const)
    : ({ type: 'image', source: android } as const);

const Nothing = () => null;

export function HomeScreen({ navigation }: NativeStackScreenProps<Routes, 'Home'>) {
  const count = useNeedCount();
  // Whoever has no team yet has only threads to look at.
  const [first] = useState<keyof HomeTabs>(() =>
    client.getState().boards.length ? 'MainChat' : 'Threads',
  );
  useEffect(() => client.openList(), []);
  return (
    <Tab.Navigator
      initialRouteName={first}
      screenOptions={{
        headerShown: true,
        headerShadowVisible: false,
        headerStyle: { backgroundColor: colors.background },
        headerTintColor: colors.text,
        tabBarActiveTintColor: colors.tint,
      }}
    >
      <Tab.Screen
        name="MainChat"
        component={MainChatScreen}
        options={{
          tabBarLabel: 'Main Chat',
          tabBarIcon: icon('number', require('../../assets/tabs/threads.png')),
          tabBarBadge: count ? badge(count) : undefined,
        }}
      />
      <Tab.Screen
        name="Threads"
        component={ThreadsScreen}
        options={{
          tabBarLabel: 'Threads',
          tabBarIcon: icon('bubble.left.fill', require('../../assets/tabs/threads.png')),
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
          tabBarLabel: 'New thread',
          tabBarIcon: icon('square.and.pencil', require('../../assets/tabs/compose.png')),
          tabBarSelectionEnabled: false,
        }}
        listeners={({ navigation: tabs }) => ({
          tabPress: () => {
            const { routes, index } = tabs.getState();
            const { space } = (routes[index]?.params ?? {}) as { space?: string };
            navigation.navigate('NewThread', { space });
          },
        })}
      />
    </Tab.Navigator>
  );
}
