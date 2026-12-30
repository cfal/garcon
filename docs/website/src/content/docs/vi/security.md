---
title: "Bảo mật và xác thực"
description: "Tìm hiểu phiên tài khoản Garcon, độ tin cậy trình thực thi, thông tin xác thực nhà cung cấp, quyền CLI, kết nối mã hóa và ứng phó khi bị xâm nhập."
---

Garcon là hệ thống điều khiển tự lưu trữ cho một người dùng, dành cho các máy thực thi đáng tin cậy. Tác nhân và lệnh terminal chạy với quyền hạn của tài khoản máy đã chọn. Garcon không phải sandbox cho các tác nhân không tin tưởng lẫn nhau.

## Tài khoản và phiên {#account-and-sessions}

Lần khởi chạy đầu tiên mở `/setup` để tạo tài khoản. Xác thực được bật theo mặc định. **Cài đặt > Máy chủ > Xác thực** cung cấp đăng xuất, đổi tên đăng nhập và đổi mật khẩu. Cả hai thay đổi thông tin xác thực đều yêu cầu mật khẩu hiện tại.

Thay đổi thông tin xác thực thành công sẽ giữ lại phiên của tab trình duyệt đã gửi yêu cầu và thu hồi các token trình duyệt trước đó. Các tab cùng nguồn sẽ cố gắng nhận token mới nhưng không được bảo đảm; các thiết bị khác phải đăng nhập lại. Đổi tên đăng nhập không làm thay đổi quyền sở hữu ticket, việc gán hay nhãn tác giả trong lịch sử.

Bộ điều khiển sở hữu các tệp riêng `auth.json` và `auth-sessions.json`. Sửa từ bên ngoài yêu cầu khởi động lại; nhiều trình ghi đồng thời không được hỗ trợ. Trạng thái phiên bị thiếu hoặc hỏng sẽ bị từ chối truy cập (fail closed). Nếu mất phản hồi thay đổi thông tin xác thực, hãy đăng nhập để xác định kết quả thay vì gửi lại một cách mù quáng.

## Đăng xuất và máy tính dùng chung {#logout-and-shared-computers}

Đăng xuất thu hồi phiên trình duyệt hiện tại, kể cả các tab dùng chung phiên đó, nhưng không thu hồi phiên trên các thiết bị khác. Nó bỏ các bản nháp cục bộ trong trình duyệt và cố gắng xóa dữ liệu không gian làm việc đã lưu trong bộ nhớ đệm. Việc dọn dẹp này không bảo đảm xóa sạch. Hãy đóng mọi tab Garcon và xóa dữ liệu trang web trước khi rời một máy tính dùng chung.

Đăng xuất không dừng tác nhân, tiến trình terminal, kết nối trình thực thi hay các khả năng CLI. Công việc đã được tiếp nhận vẫn có thể hoàn tất. Nó không thể xóa các tệp tải xuống, lịch sử bộ nhớ tạm, mục trong trình quản lý mật khẩu hay các bản sao bên ngoài. Nên dùng chế độ duyệt riêng tư và HTTPS trên những máy tính không thuộc sở hữu của bạn.

Việc khôi phục bản sao lưu xác thực và sổ đăng ký phiên cũ có thể khôi phục cả quyền truy cập đã cấp trước đây. Hãy bảo vệ những bản sao lưu đó như thông tin xác thực.

## Độ tin cậy trình thực thi {#executor-trust}

Khi dùng một trình thực thi, bạn phải tin cậy cả máy chạy trình thực thi đó lẫn tài khoản hệ điều hành mà nó sử dụng. Tiến trình con của nhà cung cấp, tệp, lịch sử gốc, Git và terminal đều dùng chung quyền hạn của tài khoản đó. Thư mục gốc cấu hình khác nhau không cô lập được các tiến trình chạy dưới cùng một tài khoản hệ điều hành; hãy dùng tài khoản hoặc container riêng khi cần cô lập.

Hồ sơ và việc gán nhà cung cấp API thuộc về bộ điều khiển. Một worker được gán có thể nhận thông tin xác thực khi thực hiện yêu cầu tới nhà cung cấp. Hãy mặc định rằng những khóa đó đã được tiết lộ cho tài khoản worker. Bỏ gán hồ sơ hoặc ngắt kết nối worker không thể thu hồi lại khóa đã tiết lộ; hãy xoay khóa tại nhà cung cấp sau khi bị xâm nhập.

Hãy xem lại [cài đặt proxy](/vi/providers/#provider-proxies) trước khi lưu hồ sơ dùng chung. Thay đổi đường đi ảnh hưởng đến các yêu cầu tương lai từ mọi trình thực thi được gán, và lưu lượng HTTP có thể bị proxy đọc được.

Đăng nhập gốc, thông tin xác thực Git, khóa SSH và bộ công cụ vẫn nằm riêng trên từng trình thực thi. Ranh giới hệ thống tệp của dự án không cô lập được các lệnh gốc tùy ý.

## Quyền CLI {#cli-grants}

Thông tin xác thực kết nối của một worker xác thực đường truyền của nó tới bộ điều khiển. Thực thi từ xa thông thường vẫn hoạt động với **Quy tắc CLI** của worker đặt ở **Tắt**, đó là mặc định tích hợp cho trình thực thi mới. Tìm chúng cạnh liên kết **Quyền** của trình thực thi dưới **Cài đặt > Máy chủ > Trình thực thi**. Các quy tắc áp dụng cho tài khoản hệ điều hành của worker. Lệnh shell có thể dùng chúng ngay cả khi quy tắc Script của worker đang Tắt. Xem [ranh giới quyền](/vi/permissions/#keep-boundaries-explicit).

Hãy xem lại cả [thao tác lẫn phạm vi](/vi/executors/connect/#cli-grants). **Chỉ đọc** cho phép đọc trên trình thực thi gốc. **Đặc quyền** cho phép mọi thao tác ngoại trừ **Bảo trì không gian làm việc** và tắt quản trị trình thực thi. **Quản trị** cho phép mọi thao tác. Với **Tùy chỉnh**, bạn có thể cho phép các thao tác cụ thể trên trình thực thi này, trên các ID đã biết ở bất cứ đâu, hoặc trên mọi trình thực thi, bao gồm tìm kiếm dùng chung. Các thao tác trên trình thực thi khác bao gồm bắt đầu công việc trên Local và trả lời phê duyệt của nhà cung cấp.

**Cho phép quản trị trình thực thi** là lựa chọn bật riêng cho từng worker từ xa. Nó bị tắt theo mặc định và không có tác dụng khi quy tắc CLI đang **Tắt**. Nó cho phép quản trị trình thực thi, tiết lộ bí mật kết nối và gán các hồ sơ nhà cung cấp hiện có sang máy tính khác. Những máy tính đó có thể nhận thông tin xác thực của nhà cung cấp. Nó không thể thay đổi quy tắc Script hay CLI; chỉ người vận hành bộ điều khiển mới thay đổi được những quy tắc đó.

Thu hồi một quy tắc sẽ vô hiệu hóa các phiên ủy quyền cũ và cố gắng hủy các yêu cầu đang chờ qua cầu nối. Nó không hoàn tác các thao tác đã được tiếp nhận cũng không dừng công việc khác đang chạy.

## Mã hóa và thông tin xác thực kết nối {#encryption-and-connection-credentials}

Đường truyền trình thực thi yêu cầu xác thực bí mật chung và mã hóa Noise ở cả hai chiều, kể cả trên `ws:`. Hãy dùng một bí mật 32 byte ngẫu nhiên được tạo độc lập cho mỗi trình thực thi. Thư viện Noise bên dưới mới và chưa được kiểm toán; các bài kiểm thử tích hợp không phải cuộc kiểm toán bảo mật.

Hãy dùng thêm TLS. TLS bảo vệ siêu dữ liệu tầng truyền bên ngoài và xác minh chứng chỉ endpoint. Noise không bảo vệ HTTP của trình duyệt, không che thời gian lưu lượng, không loại bỏ được tấn công từ chối dịch vụ và cũng không bảo mật API quản lý trả về mô tả kết nối đầy đủ. Tránh dùng chứng chỉ không được xác minh; hãy cài đúng chứng chỉ hoặc CA riêng đáng tin cậy.

URL kết nối là thông tin xác thực. Không để phần `#secret` của URL xuất hiện trong commit, nhật ký thông thường, ảnh chụp màn hình và đối số dòng lệnh. Cung cấp URL cho worker chủ động kết nối bằng `GARCON_CONTROLLER_URL` lấy từ bí mật dịch vụ riêng. Worker đọc và xóa biến này khỏi môi trường trước khi khởi chạy tiến trình con tác nhân và terminal, nhưng quản trị viên vẫn có thể kiểm tra biến môi trường ban đầu.

Thông tin xác thực listener nằm ở `<config-dir>/executor/executor-secret.json`; mô tả kết nối của bộ điều khiển nằm trong `executors.json` riêng tư. Hãy giới hạn các tệp này, thư mục cha, bản sao lưu và khóa riêng TLS chỉ cho tài khoản vận hành. Lệnh hiện rõ URL kết nối in ra đầu ra nhạy cảm.

## Ứng phó khi bị xâm nhập {#compromise-response}

1. Cô lập truy cập mạng và đặt **Quy tắc CLI** của worker về **Tắt** trong **Cài đặt > Máy chủ > Trình thực thi**.
2. Dừng công việc gốc trên worker theo nhu cầu. Tắt trình thực thi đang được dùng hoặc sửa kết nối của nó có thể bị từ chối; những điều khiển này không phải nút dừng tiến trình khẩn cấp.
3. Tắt trình thực thi và thay bí mật chung trên cả hai đầu, giữ nguyên ID nếu các cuộc trò chuyện đã lưu vẫn tham chiếu tới nó.
4. Xoay mọi thông tin xác thực của nhà cung cấp, Git hoặc loại khác đã bị tiết lộ cho tài khoản bị xâm nhập.
5. Kiểm tra các thay đổi đã được chấp nhận và chỉ kết nối lại sau khi đã chắc chắn worker lại đáng tin cậy.

Với worker đang lắng nghe, hãy dừng nó, chỉ xóa tệp bí mật listener riêng của nó, khởi động lại để tạo bí mật mới, chủ động cho hiện bí mật rồi cập nhật mô tả kết nối trên bộ điều khiển. Với worker chủ động kết nối, hãy cập nhật kết nối đã lưu của bộ điều khiển bằng bí mật ngẫu nhiên mới và thay thông tin xác thực dịch vụ của nó.

Ngắt kết nối không phải hủy công việc. Các lượt gốc có thể tiếp tục trong thời gian chờ kết nối lại; khởi động lại bộ điều khiển không khôi phục trạng thái thực thi đang chạy. Xem [khôi phục trình thực thi](/vi/executors/#offline-and-disconnected-machines).
