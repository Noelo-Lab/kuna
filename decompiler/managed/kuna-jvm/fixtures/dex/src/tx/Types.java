package tx;

public class Types {
   interface Seq<T> extends Iterable<T> {
      T at(int index);
   }

   interface Sink {
      void take(Integer value);
   }

   static final class Arr<T> implements Seq<T> {
      private final Object[] items;

      @SafeVarargs
      Arr(T... items) {
         this.items = items;
      }

      @SuppressWarnings("unchecked")
      public T at(int index) {
         return (T) this.items[index];
      }

      public java.util.Iterator<T> iterator() {
         return new java.util.Iterator<T>() {
            int next;

            public boolean hasNext() {
               return this.next < Arr.this.items.length;
            }

            @SuppressWarnings("unchecked")
            public T next() {
               return (T) Arr.this.items[this.next++];
            }
         };
      }
   }

   static <T extends Comparable<T>> T max(Seq<T> values, T floor) {
      T best = floor;
      for (T v : values) {
         if (v.compareTo(best) > 0) {
            best = v;
         }
      }
      return best;
   }

   static int flags(Seq<String> names, Sink sink) {
      int mode = 0;
      if (names.at(0).isEmpty()) {
         mode = 2;
      }
      sink.take(mode);
      return mode;
   }

   public static void main(String[] args) {
      Seq<String> names = new Arr<>("b", "c", "a");
      StringBuilder out = new StringBuilder();
      out.append(max(names, "a"));
      out.append(flags(new Arr<>(""), v -> out.append(v)));
      System.out.println(out);
   }
}
