package pkg;

import java.util.AbstractList;
import java.util.ArrayList;
import java.util.Collection;
import java.util.List;
import java.util.function.Supplier;

public class TestNarrowingCastKept<E extends CharSequence> {
   Collection<E> kept;
   Object any;

   static int size(Collection<String> c) {
      return c.size();
   }

   static Collection<String> local(List<String> list) {
      Collection<String> c = (ArrayList<String>)list;
      Object o = (ArrayList<String>)list;
      Collection raw = (ArrayList)list;
      return raw.contains(o) ? c : null;
   }

   static Collection<String> returned(List<String> list) {
      return (ArrayList<String>)list;
   }

   static int argument(List<String> list) {
      return size((ArrayList<String>)list);
   }

   static int chain(Collection<String> in) {
      List<String> l = (List<String>)in;
      AbstractList<String> a = (AbstractList<String>)l;
      Collection<String> c = (ArrayList<String>)a;
      return c.size() + l.size();
   }

   int field(List<E> list, Supplier<? extends Collection<E>> s) {
      this.kept = (ArrayList<E>)list;
      this.any = (ArrayList<E>)s.get();
      Collection<E> c = (ArrayList<E>)s.get();
      return this.kept.size() + c.size();
   }

   static <T extends Comparable<T>> String bound(Comparable<T> c, List<? extends T> more) {
      Object o = (String)c;
      Comparable<?> d = (Integer)more.get(0);
      return o.toString() + d;
   }

   static Object[] arrays(List<Object> items, Object[] values) {
      Object[] a = (String[])values;
      Object o = (Object[])items.get(0);
      return items.contains(o) ? a : null;
   }
}
